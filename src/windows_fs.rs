use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;

use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    GetVolumeInformationByHandleW,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

pub(crate) fn is_reparse(meta: &Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn invalid_path() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "expected a resolved Windows drive or UNC path")
}

fn open_component(path: &Path) -> io::Result<File> {
    // OpenOptions uses CreateFileW. Denying delete and write sharing while walking
    // keeps another process from renaming the directory or changing its reparse data.
    let f = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if is_reparse(&f.metadata()?) {
        return Err(io::Error::new(ErrorKind::PermissionDenied, "refusing to follow a Windows reparse point"));
    }
    Ok(f)
}

fn open_chain(path: &Path) -> io::Result<Vec<File>> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else { return Err(invalid_path()) };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..))
        || parts.next() != Some(Component::RootDir)
    {
        return Err(invalid_path());
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    current.push("\\");
    let mut handles = vec![open_component(&current)?];
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else { return Err(invalid_path()) };
        if name.encode_wide().any(|c| matches!(c, 0 | 58))
            || name.as_encoded_bytes().ends_with(b".")
            || name.as_encoded_bytes().ends_with(b" ")
        {
            return Err(invalid_path());
        }
        current.push(name);
        let f = open_component(&current)?;
        if parts.peek().is_some() && !f.metadata()?.is_dir() {
            return Err(io::Error::new(ErrorKind::NotADirectory, "non-directory in resolved path"));
        }
        handles.push(f);
    }
    Ok(handles)
}

pub(crate) fn open_read(path: &Path) -> io::Result<File> {
    Ok(open_chain(path)?.pop().expect("root opened"))
}

pub(crate) fn directory_names(path: &Path) -> io::Result<Vec<String>> {
    let _handles = open_chain(path)?;
    std::fs::read_dir(path)?
        .map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?;
            Ok(format!("{}{}", entry.file_name().to_string_lossy(), if kind.is_dir() { "/" } else { "" }))
        })
        .collect()
}

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !is_reparse(&m) => return Ok(()),
        Ok(_) => return Err(io::Error::new(ErrorKind::PermissionDenied, "private storage path is not an ordinary directory")),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir(parent)?;
        let parent = open_read(&std::path::absolute(parent)?)?;
        let mut flags = 0;
        if unsafe {
            GetVolumeInformationByHandleW(parent.as_raw_handle(), null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::Error::new(ErrorKind::Unsupported, "private data requires a Windows volume with persistent ACLs"));
        }
    }
    match create_new_private_dir(path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !is_reparse(&m)) => {
            Ok(())
        }
        other => other,
    }
}

pub(crate) fn create_new_private_dir(path: &Path) -> io::Result<()> {
    // A protected DACL grants access only to the owner; ordinary new files
    // and directories under it inherit the ACE. Existing directories are unchanged.
    let sddl: Vec<u16> = "D:P(A;OICI;FA;;;OW)".encode_utf16().chain(Some(0)).collect();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut descriptor = null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut descriptor, null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let attrs = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let result = if unsafe { CreateDirectoryW(wide.as_ptr(), &attrs) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    unsafe { LocalFree(descriptor) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_reads_refuse_junction_parents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let real = dir.path().join("ordinary");
        let alias = dir.path().join("junction");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("fixture.txt"), b"content").unwrap();
        assert!(open_read(&root.join("ordinary").join("fixture.txt")).is_ok());
        let output =
            std::process::Command::new("cmd.exe").arg("/D").arg("/C").arg("mklink").arg("/J").arg(&alias).arg(&real).output().unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert_eq!(open_read(&root.join("junction").join("fixture.txt")).unwrap_err().kind(), ErrorKind::PermissionDenied);
        std::fs::remove_dir(alias).unwrap();
    }
}
