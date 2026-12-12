//! Time machine: content-addressed snapshots of the entire workspace.
//!
//! A snapshot covers every file that is not ignored, no matter what changed it — the agent's
//! own edits, shell commands, subagents or the user's editor — so a restore is exact.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::{
    ffi::OsStringExt,
    fs::{DirBuilderExt, PermissionsExt, symlink},
};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Files larger than this are left out of snapshots (and therefore never touched by a restore).
pub const MAX_FILE: u64 = 16 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Digest([u8; 32]);

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    pub fn hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(Self(*blake3::Hash::from_hex(s).context("invalid digest")?.as_bytes()))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex()[..12])
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Digest::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Exec,
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub hash: Digest,
    pub size: u64,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
}

impl Entry {
    /// Permission bits captured with the entry, with the historical kind default when absent.
    pub(crate) fn permissions(&self) -> u32 {
        self.mode.unwrap_or(if self.kind == Kind::Exec { 0o700 } else { 0o600 }) & 0o777
    }

    pub(crate) fn with_permissions(mut self, mode: u32) -> Self {
        self.mode = Some(mode & 0o777);
        self
    }
}

/// Workspace-relative path (always `/`-separated) to entry.
pub type Manifest = BTreeMap<String, Entry>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub written: usize,
    pub deleted: usize,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Stat {
    mtime_ns: u64,
    size: u64,
    kind: Kind,
    hash: Digest,
    #[serde(default)]
    mode: Option<u32>,
}

pub struct Store {
    root: PathBuf,
    dir: PathBuf,
    index_path: PathBuf,
    index: Mutex<HashMap<String, Stat>>,
}

fn index_path(data_dir: &Path, root: &Path) -> PathBuf {
    // Several isolated copies of one logical project can share the same immutable object store.
    // The scan cache cannot share that namespace: paths are workspace-relative and mtimes from one
    // copy say nothing about another, so each physical root gets its own cache file.
    let key = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex().to_string();
    data_dir.join(format!("index-{key}.json"))
}

pub(crate) fn canonical_root(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

impl Store {
    /// Opens the store for `root`, kept under `data_dir` so the workspace itself is never touched.
    pub fn open(root: &Path, data_dir: &Path) -> Result<Self> {
        let root = canonical_root(root);
        let dir = data_dir.join("objects");
        let index_path = index_path(data_dir, &root);
        let index = fs::read(&index_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Ok(Self { root, dir, index_path, index: Mutex::new(index) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Drops this physical root's scan cache. Immutable objects are shared and stay behind.
    pub fn discard_index(&self) {
        let _ = fs::remove_file(&self.index_path);
    }

    /// The same object store, applied to another directory (a private copy of the workspace).
    pub fn fork(&self, root: &Path) -> Self {
        let root = canonical_root(root);
        let data = self.dir.parent().unwrap_or(&self.dir).to_path_buf();
        let index_path = index_path(&data, &root);
        let index = fs::read(&index_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { root, dir: self.dir.clone(), index_path, index: Mutex::new(index) }
    }

    /// Captures the current workspace. Returns the manifest's own digest and the manifest.
    pub fn snapshot(&self) -> Result<(Digest, Manifest)> {
        // Files modified within this window of the scan could change again without a visible
        // mtime change, so their cached hash is not trusted ("racily clean" in git terms).
        let racy_after = SystemTime::now()
            .checked_sub(Duration::from_secs(2))
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as u64);
        let index = self.index.lock().unwrap().clone();

        let entries: Vec<(String, Stat)> = walk(&self.root, &self.root)?
            .par_iter()
            .map(|rel| -> Result<Option<_>> {
                let path = self.root.join(rel);
                let meta = fs::symlink_metadata(&path).with_context(|| format!("snapshotting {rel}"))?;
                #[cfg(windows)]
                anyhow::ensure!(!crate::windows_fs::is_reparse(&meta), "snapshots cannot track Windows reparse points: {rel}");
                let kind = if meta.file_type().is_symlink() {
                    Kind::Link
                } else if portable_mode(&meta.permissions()) & 0o111 != 0 {
                    Kind::Exec
                } else {
                    Kind::File
                };
                if meta.len() > MAX_FILE {
                    return Ok(None);
                }
                let mtime_ns = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
                let mode = (kind != Kind::Link).then(|| portable_mode(&meta.permissions()) & 0o777);
                if let Some(s) = index.get(rel)
                    && s.mtime_ns == mtime_ns
                    && s.size == meta.len()
                    && s.kind == kind
                    && s.mode == mode
                    && mtime_ns < racy_after
                {
                    return Ok(Some((rel.clone(), *s)));
                }
                let bytes = if kind == Kind::Link {
                    fs::read_link(&path)?.into_os_string().into_encoded_bytes()
                } else {
                    #[cfg(unix)]
                    {
                        fs::read(&path).with_context(|| format!("snapshotting {rel}"))?
                    }
                    #[cfg(windows)]
                    {
                        crate::tools::read_open_file(&crate::tools::open_read_path(&path)?, MAX_FILE)?
                    }
                };
                let hash = self.put(&bytes)?;
                Ok(Some((rel.clone(), Stat { mtime_ns, size: bytes.len() as u64, kind, hash, mode })))
            })
            .filter_map(Result::transpose)
            .collect::<Result<_>>()?;

        let manifest: Manifest =
            entries.iter().map(|(p, s)| (p.clone(), Entry { hash: s.hash, size: s.size, kind: s.kind, mode: s.mode })).collect();
        let id = self.put(&serde_json::to_vec(&manifest)?)?;

        let fresh: HashMap<String, Stat> = entries.into_iter().collect();
        if let Ok(bytes) = serde_json::to_vec(&fresh) {
            let _ = atomic_write(&self.index_path, &bytes, None);
        }
        *self.index.lock().unwrap() = fresh;
        Ok((id, manifest))
    }

    pub fn manifest(&self, id: Digest) -> Result<Manifest> {
        Ok(serde_json::from_slice(&self.get(id)?)?)
    }

    pub fn get(&self, id: Digest) -> Result<Vec<u8>> {
        let bytes = fs::read(self.object(id)).with_context(|| format!("missing object {id}"))?;
        if Digest::of(&bytes) != id {
            bail!("corrupt snapshot object {id}");
        }
        Ok(bytes)
    }

    fn put(&self, bytes: &[u8]) -> Result<Digest> {
        let id = Digest::of(bytes);
        let path = self.object(id);
        if !path.exists() {
            create_private_dir(path.parent().unwrap())?;
            atomic_write(&path, bytes, Some(0o600))?;
        }
        Ok(id)
    }

    /// Deletes every object not reachable from `keep` (manifest ids) or the scan cache. Returns
    /// the number of files and bytes freed.
    pub fn gc(&self, keep: &[Digest]) -> Result<(usize, u64)> {
        let mut live: std::collections::HashSet<Digest> = self.index.lock().unwrap().values().map(|s| s.hash).collect();
        for &id in keep {
            let m = self.manifest(id)?;
            live.insert(id);
            live.extend(m.values().map(|e| e.hash));
        }
        let (mut files, mut bytes) = (0, 0);
        let shards = match fs::read_dir(&self.dir) {
            Ok(shards) => shards,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, 0)),
            Err(e) => return Err(e.into()),
        };
        for shard in shards.flatten() {
            for obj in fs::read_dir(shard.path()).into_iter().flatten().flatten() {
                let name = format!("{}{}", shard.file_name().to_string_lossy(), obj.file_name().to_string_lossy());
                if Digest::parse(&name).is_ok_and(|d| !live.contains(&d)) {
                    bytes += obj.metadata().map_or(0, |m| m.len());
                    fs::remove_file(obj.path())?;
                    files += 1;
                }
            }
            let _ = fs::remove_dir(shard.path());
        }
        Ok((files, bytes))
    }

    fn object(&self, id: Digest) -> PathBuf {
        let hex = id.hex();
        self.dir.join(&hex[..2]).join(&hex[2..])
    }

    pub(crate) fn put_bytes(&self, bytes: &[u8]) -> Result<Digest> {
        self.put(bytes)
    }

    /// Makes the workspace match `target` exactly. Ignored and oversized files are untouched.
    pub fn restore(&self, target: &Manifest) -> Result<Restored> {
        let (_, current) = self.snapshot()?;
        self.restore_from(&current, target)
    }

    /// Applies only the reviewed delta, from immutable objects rather than live working files.
    pub fn merge(&self, source: &Store, base: &Manifest, after: &Manifest) -> Result<Vec<Change>> {
        let (_, current) = self.snapshot()?;
        let mut target = current.clone();
        let delta = changes(base, after);
        for c in &delta {
            if current.get(&c.path) != base.get(&c.path) {
                bail!("No files merged: {} changed in the workspace", c.path);
            }
            if let Some(e) = after.get(&c.path) {
                self.put(&source.get(e.hash)?)?;
                target.insert(c.path.clone(), *e);
            } else {
                target.remove(&c.path);
            }
        }
        self.restore_from(&current, &target)?;
        Ok(delta)
    }

    pub fn restore_from(&self, current: &Manifest, target: &Manifest) -> Result<Restored> {
        #[cfg(windows)]
        anyhow::ensure!(
            !current.values().chain(target.values()).any(|e| e.kind == Kind::Link),
            "restoring symlinks is not supported on Windows"
        );
        for (rel, entry) in target.iter().filter(|(p, e)| current.get(*p) != Some(*e)) {
            let path = self.resolve(rel)?;
            self.get(entry.hash)?;
            let mut blocked = false;
            for ancestor in Path::new(rel).ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()) {
                let ancestor = ancestor.to_str().unwrap();
                if target.contains_key(ancestor) {
                    bail!("conflicting manifest paths: {ancestor} and {rel}");
                }
                blocked |= current.contains_key(ancestor);
            }
            // Tracked parent files are removed before children are written.
            if blocked {
                continue;
            }
            reject_link_parents(&self.root, &path)?;
            if !current.contains_key(rel)
                && let Ok(meta) = fs::symlink_metadata(&path)
            {
                if !meta.is_dir() && !untracked_matches(&path, entry) {
                    bail!("restore would overwrite an untracked file: {rel}");
                } else if !meta.is_dir() {
                    continue;
                }
                let prefix = format!("{rel}/");
                if target.range(prefix.clone()..).next().is_some_and(|(p, _)| p.starts_with(&prefix)) {
                    bail!("refusing to replace directory with retained files: {rel}");
                }
                check_directory(&self.root, &path, current)?;
            }
        }
        let mut done = Restored::default();
        for path in current.keys().filter(|p| !target.contains_key(*p)) {
            let abs = self.resolve(path)?;
            reject_link_parents(&self.root, &abs)?;
            fs::remove_file(&abs).with_context(|| format!("removing {path}"))?;
            prune_empty_dirs(&self.root, abs.parent());
            done.deleted += 1;
        }
        for (path, entry) in target {
            if current.get(path) == Some(entry) {
                continue;
            }
            let abs = self.resolve(path)?;
            reject_link_parents(&self.root, &abs)?;
            if let Some(parent) = abs.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = self.get(entry.hash)?;
            if let Ok(meta) = fs::symlink_metadata(&abs) {
                if meta.is_dir() {
                    fs::remove_dir(&abs).with_context(|| format!("refusing to replace nonempty directory {path}"))?;
                } else if meta.is_symlink() {
                    fs::remove_file(&abs)?;
                }
            }
            match entry.kind {
                Kind::Link => {
                    #[cfg(unix)]
                    {
                        let _ = fs::remove_file(&abs);
                        symlink(std::ffi::OsString::from_vec(bytes), &abs)?;
                    }
                    #[cfg(windows)]
                    unreachable!("link manifests were rejected before restore");
                }
                Kind::File | Kind::Exec => {
                    let mode = entry.mode.unwrap_or(if entry.kind == Kind::Exec { 0o700 } else { 0o600 }) & 0o777;
                    atomic_write(&abs, &bytes, Some(mode))?;
                }
            }
            done.written += 1;
        }
        self.snapshot()?;
        Ok(done)
    }

    fn resolve(&self, rel: &str) -> Result<PathBuf> {
        let path = Path::new(rel);
        if rel.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(n) if n != ".git")) {
            bail!("refusing unsafe manifest path {rel:?}");
        }
        Ok(self.root.join(path))
    }
}

pub fn changes(from: &Manifest, to: &Manifest) -> Vec<Change> {
    let mut out: Vec<Change> = to
        .iter()
        .filter_map(|(p, e)| match from.get(p) {
            None => Some(Change { path: p.clone(), kind: ChangeKind::Added }),
            Some(old) if old != e => Some(Change { path: p.clone(), kind: ChangeKind::Modified }),
            _ => None,
        })
        .chain(from.keys().filter(|p| !to.contains_key(*p)).map(|p| Change { path: p.clone(), kind: ChangeKind::Deleted }))
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Ignore-rule changes must not look like deletions. A file that still exists with unchanged
/// content keeps a merge entry, including exact permission changes the worker made before hiding
/// it. Directories are not snapshot entries, so a file replaced by a directory is an ordinary
/// deletion plus new child files rather than a hidden unchanged file.
pub(crate) fn manifest_preserving_untouched_ignored(root: &Path, before: &Manifest, after: &Manifest) -> Result<Manifest> {
    let mut adjusted = after.clone();
    for (rel, base) in before {
        if after.contains_key(rel) {
            continue;
        }
        let path = root.join(rel);
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_dir() {
            continue;
        }
        if !meta.file_type().is_file() && !meta.file_type().is_symlink() {
            bail!("{rel} is a special file, which isolated workspace snapshots cannot merge safely");
        }
        // A base child can still be reachable through a replacement symlinked directory. It is
        // not an unchanged file in the worker's tree, so retaining it would conflict with the
        // ancestor link during restore.
        let replaced_ancestor = Path::new(rel).ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()).any(|ancestor| {
            after.contains_key(ancestor.to_str().expect("workspace paths are UTF-8"))
                || fs::symlink_metadata(root.join(ancestor)).is_ok_and(|meta| !meta.file_type().is_dir())
        });
        if replaced_ancestor {
            continue;
        }
        let kind = if meta.file_type().is_symlink() {
            crate::snapshot::Kind::Link
        } else if portable_mode(&meta.permissions()) & 0o111 != 0 {
            crate::snapshot::Kind::Exec
        } else {
            crate::snapshot::Kind::File
        };
        if (kind == crate::snapshot::Kind::Link) != (base.kind == crate::snapshot::Kind::Link) {
            bail!("{rel} changed type but is no longer tracked by the isolated snapshot");
        }
        let bytes = match kind {
            crate::snapshot::Kind::Link => fs::read_link(&path).map(|p| p.into_os_string().into_encoded_bytes()),
            _ => fs::read(&path),
        };
        let same_content = meta.len() == base.size && bytes.is_ok_and(|bytes| crate::snapshot::Digest::of(&bytes) == base.hash);
        if !same_content {
            bail!("{rel} changed but is no longer tracked by the isolated snapshot");
        }
        let mut entry = *base;
        if kind != crate::snapshot::Kind::Link {
            let mode = portable_mode(&meta.permissions()) & 0o777;
            entry.kind = kind;
            if mode != base.permissions() || kind != base.kind {
                entry = entry.with_permissions(mode);
            }
        }
        adjusted.insert(rel.clone(), entry);
    }
    Ok(adjusted)
}

/// Reserved proof file a parallel task worker leaves in its private workspace. It is runner
/// protocol, never workspace content, a checkpoint diff, or something that can merge back.
pub(crate) const COMPLETION_MARKER: &str = ".eviq-task-complete";

/// Reserved directory used for isolated workspace copies when central Eviq storage is physically
/// below the workspace root. Copies are runner machinery, never workspace content.
pub(crate) const INTERNAL_WORKSPACES: &str = ".eviq-workspaces";

/// Reserved directory for workspace/artifact lock files. Lock files are coordination machinery,
/// often transient while a scan is walking a broad workspace.
pub(crate) const INTERNAL_LOCKS: &str = "pending-locks";

fn internal_lock_path(path: &Path) -> bool {
    // Artifact locks live below `<central sessions>/pending-locks`. A project may itself have a
    // directory named `pending-locks`; only the central session shape is runner machinery.
    let mut in_sessions = false;
    for component in path.components() {
        let Component::Normal(name) = component else {
            in_sessions = false;
            continue;
        };
        if in_sessions && name == INTERNAL_LOCKS {
            return true;
        }
        in_sessions = name == "sessions";
    }
    false
}

/// Generated dependency/build/cache directories and runner protocol files are never part of
/// Eviq snapshots. They are reproducible, often huge, or meaningless as workspace content.
pub(crate) fn generated_artifact(path: &Path) -> bool {
    const DIRS: &[&str] = &["node_modules", "target", "__pycache__", ".pytest_cache", ".venv", "venv"];
    path.file_name().is_some_and(|n| n == COMPLETION_MARKER)
        || internal_lock_path(path)
        || path.components().any(|c| matches!(c, Component::Normal(n) if n == INTERNAL_WORKSPACES || DIRS.iter().any(|d| n == *d)))
        || path.extension().is_some_and(|e| e == "pyc")
}

/// Like [`generated_artifact`], but judged relative to the scanned workspace root. A worker whose
/// root is itself below `.eviq-workspaces` or a build directory must still snapshot its own files.
pub(crate) fn generated_artifact_in(root: &Path, path: &Path) -> bool {
    generated_artifact(path.strip_prefix(root).unwrap_or(path))
}

/// All non-ignored files below `dir`, as sorted paths relative to `root`.
pub fn walk(root: &Path, dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let filter_root = root.to_path_buf();
    for entry in ignore::WalkBuilder::new(dir)
        .hidden(false)
        .require_git(false)
        .add_custom_ignore_filename(".eviqignore")
        .filter_entry(move |e| e.file_name() != ".git" && !generated_artifact_in(&filter_root, e.path()))
        .build()
    {
        let e = entry?;
        if e.file_type().is_some_and(|t| t.is_file() || t.is_symlink()) {
            let rel = e.path().strip_prefix(root)?.to_str().context("workspace path is not UTF-8")?;
            #[cfg(unix)]
            out.push(rel.to_owned());
            #[cfg(windows)]
            out.push(rel.replace('\\', "/"));
        }
    }
    out.sort();
    Ok(out)
}

/// Like `atomic_write`, and on disk before it returns: the data is flushed before the rename that
/// publishes it, and the directory after, so a power cut leaves the old file or the new one,
/// never a truncated mix.
pub fn durable_write(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let dir = path.parent().context("missing parent directory")?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(bytes)?;
    if let Some(mode) = mode {
        set_portable_mode(f.as_file(), mode)?;
    }
    f.as_file().sync_all()?;
    f.persist(path).with_context(|| format!("writing {}", path.display()))?;
    sync_dir(dir);
    Ok(())
}

/// Like `durable_write`, but publishes the file only when `path` does not already exist.
pub fn durable_write_new(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let dir = path.parent().context("missing parent directory")?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(bytes)?;
    if let Some(mode) = mode {
        set_portable_mode(f.as_file(), mode)?;
    }
    f.as_file().sync_all()?;
    match f.persist_noclobber(path) {
        Ok(_) => {
            sync_dir(dir);
            Ok(())
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => bail!("{} already exists", path.display()),
        Err(e) => Err(e.error).with_context(|| format!("writing {}", path.display())),
    }
}

/// Flushes a directory entry change (a rename or a new file) to disk; best effort.
pub fn sync_dir(dir: &Path) {
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(unix)]
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(windows)]
pub(crate) use crate::windows_fs::create_private_dir;

pub(crate) fn portable_mode(permissions: &fs::Permissions) -> u32 {
    #[cfg(unix)]
    {
        permissions.mode()
    }
    #[cfg(windows)]
    {
        if permissions.readonly() { 0o444 } else { 0o644 }
    }
}

fn set_portable_mode(file: &fs::File, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        file.set_permissions(fs::Permissions::from_mode(mode & 0o777))
    }
    #[cfg(windows)]
    {
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(mode & 0o200 == 0);
        file.set_permissions(permissions)
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("missing parent directory")?)?;
    f.write_all(bytes)?;
    if let Some(mode) = mode {
        set_portable_mode(f.as_file(), mode)?;
    }
    f.persist(path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn check_directory(root: &Path, dir: &Path, tracked: &Manifest) -> Result<()> {
    let mut entries = fs::read_dir(dir)?.peekable();
    if entries.peek().is_none() {
        bail!("restore would remove an untracked empty directory: {}", dir.display());
    }
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            check_directory(root, &path, tracked)?;
        } else if !path.strip_prefix(root)?.to_str().is_some_and(|rel| tracked.contains_key(rel)) {
            bail!("restore would remove an untracked file: {}", path.display());
        }
    }
    Ok(())
}

fn untracked_matches(path: &Path, entry: &Entry) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false };
    let kind = if meta.file_type().is_symlink() {
        Kind::Link
    } else if meta.file_type().is_file() && portable_mode(&meta.permissions()) & 0o111 != 0 {
        Kind::Exec
    } else if meta.file_type().is_file() {
        Kind::File
    } else {
        return false;
    };
    if kind != entry.kind || meta.len() != entry.size {
        return false;
    }
    if let Some(mode) = entry.mode
        && kind != Kind::Link
        && portable_mode(&meta.permissions()) & 0o777 != mode
    {
        return false;
    }
    let bytes = if kind == Kind::Link { fs::read_link(path).map(|p| p.into_os_string().into_encoded_bytes()) } else { fs::read(path) };
    bytes.is_ok_and(|b| Digest::of(&b) == entry.hash)
}

pub fn reject_link_parents(root: &Path, path: &Path) -> Result<()> {
    let mut current = root.to_owned();
    for component in path.strip_prefix(root)?.parent().into_iter().flat_map(Path::components) {
        current.push(component);
        match fs::symlink_metadata(&current) {
            #[cfg(windows)]
            Ok(meta) if crate::windows_fs::is_reparse(&meta) => bail!("refusing to write through a reparse point: {}", current.display()),
            Ok(meta) if meta.is_symlink() => bail!("refusing to write through symbolic link {}", current.display()),
            Ok(meta) if !meta.is_dir() => bail!("not a directory: {}", current.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

fn prune_empty_dirs(root: &Path, mut dir: Option<&Path>) {
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || fs::remove_dir(d).is_err() {
            return;
        }
        dir = d.parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, Store) {
        let ws = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(ws.path(), data.path()).unwrap();
        (ws, data, store)
    }

    #[test]
    fn object_storage_is_created_only_when_snapshotting() {
        let (_ws, data, store) = setup();
        let objects = data.path().join("objects");
        assert!(!objects.exists());
        assert_eq!(store.gc(&[]).unwrap(), (0, 0));
        assert!(!objects.exists());
        store.snapshot().unwrap();
        assert!(objects.is_dir());
    }

    #[test]
    #[cfg(unix)]
    fn store_roots_are_canonicalized() {
        let real = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let link_parent = tempfile::tempdir().unwrap();
        let link = link_parent.path().join("workspace-link");
        symlink(real.path(), &link).unwrap();

        let store = Store::open(&link, data.path()).unwrap();
        assert_eq!(store.root(), real.path().canonicalize().unwrap());
        assert_eq!(store.fork(&link).root(), real.path().canonicalize().unwrap());
    }

    #[test]
    #[cfg(unix)]
    fn newly_stored_snapshots_have_owner_only_permissions() {
        let (ws, data, store) = setup();
        fs::write(ws.path().join("fixture"), "content").unwrap();
        let (id, manifest) = store.snapshot().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o077;
        assert_eq!(mode(&data.path().join("objects")), 0);
        for id in [id, manifest["fixture"].hash] {
            let object = store.object(id);
            assert_eq!(mode(object.parent().unwrap()), 0);
            assert_eq!(mode(&object), 0);
        }
    }

    #[test]
    #[cfg(unix)]
    fn restores_every_kind_of_change() {
        let (ws, _data, store) = setup();
        let w = ws.path();
        fs::write(w.join("a.txt"), "one").unwrap();
        fs::create_dir_all(w.join("src/deep")).unwrap();
        fs::write(w.join("src/deep/b.rs"), "fn b() {}").unwrap();
        fs::write(w.join("run.sh"), "#!/bin/sh").unwrap();
        fs::set_permissions(w.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("a.txt", w.join("link")).unwrap();
        let (id, before) = store.snapshot().unwrap();
        assert_eq!(before.len(), 4);
        assert_eq!(before["run.sh"].kind, Kind::Exec);
        assert_eq!(before["link"].kind, Kind::Link);

        fs::write(w.join("a.txt"), "two").unwrap();
        fs::remove_dir_all(w.join("src")).unwrap();
        fs::write(w.join("new.txt"), "x").unwrap();
        fs::set_permissions(w.join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_file(w.join("link")).unwrap();
        fs::write(w.join("link"), "now a file").unwrap();

        let (_, after) = store.snapshot().unwrap();
        let kinds: Vec<_> = changes(&before, &after).into_iter().map(|c| (c.path, c.kind)).collect();
        assert!(kinds.contains(&("new.txt".into(), ChangeKind::Added)));
        assert!(kinds.contains(&("src/deep/b.rs".into(), ChangeKind::Deleted)));

        let report = store.restore(&store.manifest(id).unwrap()).unwrap();
        assert_eq!(report.deleted, 1);
        assert_eq!(fs::read_to_string(w.join("a.txt")).unwrap(), "one");
        assert_eq!(fs::read_to_string(w.join("src/deep/b.rs")).unwrap(), "fn b() {}");
        assert!(!w.join("new.txt").exists());
        assert_ne!(fs::metadata(w.join("run.sh")).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(fs::read_link(w.join("link")).unwrap(), PathBuf::from("a.txt"));
        assert_eq!(store.snapshot().unwrap().1, before);
    }

    #[test]
    fn gc_frees_only_unreachable_objects() {
        let (ws, _data, store) = setup();
        fs::write(ws.path().join("a.txt"), "old").unwrap();
        let (first, _) = store.snapshot().unwrap();
        fs::write(ws.path().join("a.txt"), "new contents").unwrap();
        let (second, _) = store.snapshot().unwrap();
        assert_eq!(store.gc(&[second]).unwrap().0, 2, "old blob and first manifest");
        assert!(store.manifest(first).is_err());
        assert_eq!(store.get(Digest::of(b"new contents")).unwrap(), b"new contents");
        assert_eq!(store.gc(&[second]).unwrap().0, 0);
    }

    #[test]
    fn respects_gitignore_and_skips_dot_git() {
        let (ws, _data, store) = setup();
        let w = ws.path();
        fs::write(w.join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(w.join("target")).unwrap();
        fs::write(w.join("target/big.o"), "obj").unwrap();
        fs::create_dir_all(w.join(".git")).unwrap();
        fs::write(w.join(".git/HEAD"), "ref").unwrap();
        fs::create_dir_all(w.join("__pycache__")).unwrap();
        fs::write(w.join("__pycache__/x.pyc"), "pyc").unwrap();
        fs::create_dir_all(w.join("node_modules/pkg")).unwrap();
        fs::write(w.join("node_modules/pkg/index.js"), "js").unwrap();
        fs::write(w.join("kept.rs"), "").unwrap();
        let (_, m) = store.snapshot().unwrap();
        assert_eq!(m.keys().cloned().collect::<Vec<_>>(), vec![".gitignore", "kept.rs"]);
        fs::remove_file(w.join("kept.rs")).unwrap();
        store.restore(&m).unwrap();
        assert!(
            w.join("target/big.o").exists()
                && w.join(".git/HEAD").exists()
                && w.join("__pycache__/x.pyc").exists()
                && w.join("node_modules/pkg/index.js").exists()
        );
    }

    #[test]
    fn identical_trees_share_a_digest() {
        let (ws, _data, store) = setup();
        fs::write(ws.path().join("f"), "same").unwrap();
        let (a, _) = store.snapshot().unwrap();
        let (b, _) = store.snapshot().unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn restore_checks_untracked_children_before_removing_any_files() {
        let (ws, _data, store) = setup();
        let w = ws.path();
        fs::write(w.join("notes"), "saved").unwrap();
        fs::write(w.join(".gitignore"), "*.local\n").unwrap();
        let (_, saved) = store.snapshot().unwrap();
        fs::remove_file(w.join("notes")).unwrap();
        fs::create_dir(w.join("notes")).unwrap();
        fs::write(w.join("notes/draft.local"), "only copy").unwrap();
        fs::write(w.join("another.txt"), "keep until restore succeeds").unwrap();
        let err = store.restore(&saved).unwrap_err();
        assert!(err.to_string().contains("untracked"));
        assert_eq!(fs::read_to_string(w.join("notes/draft.local")).unwrap(), "only copy");
        assert!(w.join("another.txt").exists());
        fs::remove_file(w.join("notes/draft.local")).unwrap();
        fs::create_dir(w.join("notes/empty")).unwrap();
        assert!(store.restore(&saved).is_err());
        assert!(w.join("notes/empty").is_dir() && w.join("another.txt").exists());
    }

    #[test]
    #[cfg(unix)]
    fn corrupt_blob_aborts_restore_and_private_modes_survive() {
        let (ws, _data, store) = setup();
        let file = ws.path().join("draft");
        fs::write(&file, "original").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let (_, saved) = store.snapshot().unwrap();
        fs::write(&file, "edited").unwrap();
        store.restore(&saved).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(store.object(saved["draft"].hash), "broken").unwrap();
        fs::write(&file, "still mine").unwrap();
        assert!(store.restore(&saved).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "still mine");
    }

    #[test]
    #[cfg(unix)]
    fn durable_write_new_refuses_existing_files_and_dangling_links() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("memory.md");
        durable_write_new(&file, b"one", Some(0o600)).unwrap();
        assert!(durable_write_new(&file, b"two", Some(0o600)).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"one");
        let link = dir.path().join("link.md");
        symlink("missing-target", &link).unwrap();
        assert!(durable_write_new(&link, b"two", Some(0o600)).is_err());
        assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("missing-target"));
    }

    #[test]
    fn concurrent_identical_blobs_keep_every_manifest_entry() {
        let (ws, _data, store) = setup();
        for n in 0..128 {
            fs::write(ws.path().join(n.to_string()), "duplicate").unwrap();
        }
        let (_, manifest) = store.snapshot().unwrap();
        assert_eq!(manifest.len(), 128);
        assert!(manifest.values().all(|e| e.hash == Digest::of(b"duplicate")));
    }
    #[test]
    fn scan_indexes_are_per_physical_root() {
        let data = tempfile::tempdir().unwrap();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fs::write(a.path().join("same.txt"), "aaaaa").unwrap();
        fs::write(b.path().join("same.txt"), "bbbbb").unwrap();
        let times = std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000));
        for root in [a.path(), b.path()] {
            std::fs::File::open(root.join("same.txt")).unwrap().set_times(times).unwrap();
        }

        let store_a = Store::open(a.path(), data.path()).unwrap();
        let (_, manifest_a) = store_a.snapshot().unwrap();
        let store_b = Store::open(b.path(), data.path()).unwrap();
        let (_, manifest_b) = store_b.snapshot().unwrap();
        assert_eq!(manifest_a.get("same.txt").unwrap().hash, Digest::of(b"aaaaa"));
        assert_eq!(manifest_b.get("same.txt").unwrap().hash, Digest::of(b"bbbbb"));
    }
}
