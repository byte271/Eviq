//! OS sandbox for every command the model runs. A command may read the machine but write only the
//! workspace, temp directories and package download caches. Inside the workspace, `.git` and agent
//! configuration stay read-only unless the call sets `git_write`, which always asks. There is no
//! network unless the call sets `network`.
//!
//! Linux: a private mount namespace makes the protected paths read-only, then Landlock limits
//! writes and TCP. Both are applied in a fresh single-threaded process (`eviq __sandbox`) that then
//! becomes bash. macOS: one Seatbelt profile (`sandbox-exec`) does both.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Sandbox {
    pub enabled: bool,
    /// Network for calls that do not ask for it.
    pub network: bool,
    /// Whether protected paths can be made read-only on this machine (Linux needs mount namespaces).
    pub protect: bool,
}

/// What one command is allowed beyond the defaults; both are shown in its approval prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    pub network: bool,
    pub git_write: bool,
}

/// Workspace paths that commands may read but not change. Git runs hooks from `.git` outside any
/// sandbox, and the agent directories hold instructions that later sessions follow.
pub const PROTECTED: [&str; 4] = [".git", ".eviq", ".claude", ".agents"];

/// Package download caches below the home directory. Directories holding programs that other tools
/// run later (`~/.cargo/bin`, `~/go/bin`, `~/.local/bin`, `~/.npm/_npx`) are deliberately absent.
const CACHES: [&str; 20] = [
    ".cargo/registry",
    ".cargo/git",
    ".npm/_cacache",
    ".npm/_logs",
    ".cache/pip",
    ".cache/uv",
    ".cache/go-build",
    ".cache/yarn",
    ".cache/pnpm",
    ".cache/deno",
    ".bun/install/cache",
    ".pnpm-store",
    ".local/share/pnpm/store",
    "go/pkg/mod",
    ".gradle/caches",
    ".m2/repository",
    "Library/Caches/pip",
    "Library/Caches/go-build",
    "Library/Caches/Yarn",
    "Library/pnpm/store",
];

/// Lock and index files cargo keeps directly in its home.
const CACHE_FILES: [&str; 3] = [".cargo/.package-cache", ".cargo/.package-cache-mutate", ".cargo/.global-cache"];

static SANDBOX: OnceLock<Sandbox> = OnceLock::new();

pub fn set(s: Sandbox) {
    let _ = SANDBOX.set(s);
}

static FULL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `full` mode runs commands unconfined while it is active.
pub fn full_access(on: bool) {
    FULL.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn get() -> Sandbox {
    *SANDBOX.get().unwrap_or(&Sandbox { enabled: false, network: true, protect: false })
}

/// Whether commands actually run confined right now.
pub fn active() -> bool {
    get().enabled && !FULL.load(std::sync::atomic::Ordering::Relaxed)
}

fn canonical_root(root: &Path) -> PathBuf {
    // A sandboxed child may already be running inside `root`; a relative rule interpreted there
    // would point below itself and silently remove the write grant.
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

/// Directories and files a sandboxed command may write.
fn writable(root: &Path, extra: Option<&Path>) -> Vec<PathBuf> {
    let mut v = vec![root.to_path_buf(), std::env::temp_dir(), "/tmp".into(), "/var/tmp".into(), "/dev".into()];
    if let Some(extra) = extra {
        v.push(extra.to_path_buf());
    }
    if let Some(h) = dirs::home_dir() {
        v.extend(CACHES.iter().chain(&CACHE_FILES).map(|d| h.join(d)));
    }
    v.retain(|p| p.exists());
    v.iter().filter_map(|p| p.canonicalize().ok()).collect()
}

/// Synchronous `bash -c cmd`, wrapped in the same sandbox as [`command_with_writable`]. Orchestration is a
/// blocking runner, so it cannot use tokio child processes.
pub fn command_blocking(root: &Path, cmd: &str, grant: Grant) -> std::process::Command {
    let root = canonical_root(root);
    let root = root.as_path();
    let s = get();
    let net = grant.network || s.network;
    if active() {
        #[cfg(target_os = "linux")]
        if let Ok(exe) = std::env::current_exe() {
            let protect = if !s.protect {
                "none"
            } else if grant.git_write {
                "config"
            } else {
                "all"
            };
            let mut c = std::process::Command::new(exe);
            c.arg("__sandbox").arg(root).arg(if net { "1" } else { "0" }).arg(protect).arg("").arg(cmd);
            return c;
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = std::process::Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(seatbelt(root, net, grant.git_write, s.protect, None)).args(["bash", "-c", cmd]);
            return c;
        }
    }
    let mut c = std::process::Command::new("bash");
    c.arg("-c").arg(cmd);
    c
}

/// `bash -c cmd`, wrapped in the sandbox when it is enabled and supported, with one additional
/// private directory the call may write.
pub fn command_with_writable(root: &Path, extra: Option<&Path>, cmd: &str, grant: Grant) -> tokio::process::Command {
    let root = canonical_root(root);
    let root = root.as_path();
    let s = get();
    let net = grant.network || s.network;
    if active() {
        #[cfg(target_os = "linux")]
        if let Ok(exe) = std::env::current_exe() {
            let protect = if !s.protect {
                "none"
            } else if grant.git_write {
                "config"
            } else {
                "all"
            };
            let mut c = tokio::process::Command::new(exe);
            let extra = extra.and_then(|p| p.canonicalize().ok()).unwrap_or_default();
            c.arg("__sandbox").arg(root).arg(if net { "1" } else { "0" }).arg(protect).arg(extra).arg(cmd);
            return c;
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = tokio::process::Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(seatbelt(root, net, grant.git_write, s.protect, extra)).args(["bash", "-c", cmd]);
            return c;
        }
    }
    let mut c = tokio::process::Command::new("bash");
    c.arg("-c").arg(cmd);
    c
}

/// The protected paths of `root` for one call; `.git` is left out when the call may write it.
fn protected(root: &Path, git_write: bool) -> Vec<PathBuf> {
    PROTECTED.iter().filter(|p| !(git_write && **p == ".git")).map(|p| root.join(p)).collect()
}

#[cfg(target_os = "macos")]
fn seatbelt(root: &Path, net: bool, git_write: bool, protect: bool, extra: Option<&Path>) -> String {
    let esc = |p: &Path| p.display().to_string().replace('\\', "\\\\").replace('"', "\\\"");
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let keep: String = if protect {
        protected(&root, git_write).iter().map(|p| format!(" (require-not (subpath \"{}\"))", esc(p))).collect()
    } else {
        String::new()
    };
    let mut other: Vec<String> = writable(&root, extra)
        .iter()
        .filter(|p| **p != root)
        .map(|p| if p.is_dir() { format!("(subpath \"{}\")", esc(p)) } else { format!("(literal \"{}\")", esc(p)) })
        .collect();
    other.push("(subpath \"/private/var/folders\")".into());
    let mut p = format!(
        "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (require-all (subpath \"{}\"){keep}))\n(allow file-write* {})\n",
        esc(&root),
        other.join(" ")
    );
    if !net {
        p.push_str("(deny network-outbound (remote ip \"*:*\"))\n(deny network-bind (local ip \"*:*\"))\n");
    }
    p
}

/// Whether this machine lets an unprivileged process make paths read-only in a private mount
/// namespace. Checked once at startup in a throwaway child.
#[cfg(target_os = "linux")]
pub fn can_protect() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe)
        .arg("__sandbox")
        .arg("--probe")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(not(target_os = "linux"))]
pub fn can_protect() -> bool {
    cfg!(target_os = "macos")
}

/// Makes `paths` read-only for this process and its children, in a new mount namespace.
#[cfg(target_os = "linux")]
fn make_read_only(paths: &[PathBuf]) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let paths: Vec<&PathBuf> = paths.iter().filter(|p| p.symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink())).collect();
    let err = std::io::Error::last_os_error;
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let own_ns = uid == 0 && unsafe { libc::unshare(libc::CLONE_NEWNS) } == 0;
    if !own_ns {
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
            return Err(err());
        }
        std::fs::write("/proc/self/setgroups", "deny")?;
        std::fs::write("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
        std::fs::write("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
    }
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::other("path contains NUL"));
    let none = std::ptr::null::<libc::c_char>();
    let root = c(Path::new("/"))?;
    if unsafe { libc::mount(none, root.as_ptr(), none, libc::MS_REC | libc::MS_PRIVATE, std::ptr::null()) } != 0 {
        return Err(err());
    }
    for p in paths {
        let path = c(p)?;
        if unsafe { libc::mount(path.as_ptr(), path.as_ptr(), none, libc::MS_BIND | libc::MS_REC, std::ptr::null()) } != 0 {
            return Err(err());
        }
        // A remount must keep the flags the kernel locked on the original mount.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
            return Err(err());
        }
        let mut flags = libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY;
        for (st_flag, ms_flag) in [
            (libc::ST_NOSUID, libc::MS_NOSUID),
            (libc::ST_NODEV, libc::MS_NODEV),
            (libc::ST_NOEXEC, libc::MS_NOEXEC),
            (libc::ST_NOATIME, libc::MS_NOATIME),
            (libc::ST_NODIRATIME, libc::MS_NODIRATIME),
            (libc::ST_RELATIME, libc::MS_RELATIME),
        ] {
            if st.f_flag & st_flag != 0 {
                flags |= ms_flag;
            }
        }
        if unsafe { libc::mount(none, path.as_ptr(), none, flags, std::ptr::null()) } != 0 {
            return Err(err());
        }
    }
    Ok(())
}

/// Entry point of `eviq __sandbox ROOT NET PROTECT EXTRA CMD`: restricts this process, then becomes bash.
/// `PROTECT` is `all`, `config` (everything but `.git`) or `none`; `EXTRA` may be empty.
#[cfg(target_os = "linux")]
pub fn enter(args: &[String]) -> ! {
    use landlock::{ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, path_beneath_rules};
    use std::os::unix::process::CommandExt;
    if args.first().is_some_and(|a| a == "--probe") {
        let dir = std::env::temp_dir().join(format!("eviq-probe-{}", std::process::id()));
        let ok = std::fs::create_dir_all(&dir).is_ok()
            && make_read_only(std::slice::from_ref(&dir)).is_ok()
            && std::fs::write(dir.join("x"), "").is_err();
        let _ = std::fs::remove_dir(&dir);
        std::process::exit(if ok { 0 } else { 1 });
    }
    let [root, net, protect, extra, cmd] = args else {
        eprintln!("usage: eviq __sandbox ROOT NET PROTECT EXTRA CMD");
        std::process::exit(2);
    };
    let root = Path::new(root);
    let extra = (!extra.is_empty()).then(|| Path::new(extra.as_str()));
    if protect != "none"
        && let Err(e) = make_read_only(&protected(root, protect == "config"))
    {
        eprintln!("[eviq] could not make .git and agent configuration read-only: {e}");
    }
    let abi = ABI::V5;
    let applied = (|| -> Result<RulesetStatus, landlock::RulesetError> {
        let mut rs = Ruleset::default().handle_access(AccessFs::from_all(abi))?;
        if net == "0" {
            rs = rs.handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)?;
        }
        let status = rs
            .create()?
            .add_rules(path_beneath_rules(["/"], AccessFs::from_read(abi)))?
            .add_rules(path_beneath_rules(writable(root, extra), AccessFs::from_all(abi)))?
            .restrict_self()?;
        Ok(status.ruleset)
    })();
    match applied {
        Ok(RulesetStatus::NotEnforced) | Err(_) => eprintln!("[eviq] Landlock is unavailable on this kernel; running unsandboxed"),
        Ok(_) => {}
    }
    let err = std::process::Command::new("bash").arg("-c").arg(cmd).exec();
    eprintln!("[eviq] exec bash: {err}");
    std::process::exit(127);
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn protected_paths_leave_out_git_only_when_granted() {
        let root = Path::new("/w");
        assert!(protected(root, false).contains(&root.join(".git")));
        assert!(!protected(root, true).contains(&root.join(".git")));
        assert!(protected(root, true).contains(&root.join(".eviq")));
    }

    #[test]
    fn program_directories_are_never_writable() {
        let Some(h) = dirs::home_dir() else { return };
        for d in [".cargo/bin", "go/bin", ".local/bin", ".npm/_npx", ".cargo", ".cache"] {
            assert!(!CACHES.contains(&d) && !CACHE_FILES.contains(&d), "{d}");
            let p = h.join(d).canonicalize().unwrap_or(h.join(d));
            assert!(!writable(Path::new("/nonexistent"), None).contains(&p), "{d}");
        }
    }

    #[test]
    fn private_home_is_writable_only_when_granted() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let granted = writable(Path::new("/nonexistent"), Some(&home));
        assert!(granted.contains(&home.canonicalize().unwrap()));
        assert!(!writable(Path::new("/nonexistent"), None).contains(&home.canonicalize().unwrap()));
    }
}
