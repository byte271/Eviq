//! OS sandbox for every command the model runs. A command may read the machine but write only the
//! workspace, temp directories and package download caches. Inside the workspace, `.git` and agent
//! configuration stay read-only unless the call sets `git_write`, which always asks. There is no
//! network unless the call sets `network`.
//!
//! Linux: a private mount namespace makes the protected paths read-only, then Landlock limits
//! writes and TCP. Network-denied commands also get a new network namespace with no routes.
//! These restrictions are applied in a fresh single-threaded process (`eviq __sandbox`) that then
//! becomes bash. macOS: one Seatbelt profile (`sandbox-exec`) confines writes and network access.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::OnceLock;

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;

#[derive(Clone, Copy, Debug)]
pub struct Sandbox {
    pub enabled: bool,
    /// Network for calls that do not ask for it.
    #[cfg_attr(windows, allow(dead_code))]
    pub network: bool,
    /// Whether protected paths can be made read-only on this machine (Linux needs mount namespaces).
    #[cfg_attr(windows, allow(dead_code))]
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
#[cfg(unix)]
pub const PROTECTED: [&str; 6] = [".git", ".eviq", ".claude", ".agents", ".codex", ".cursor"];

/// Package download caches below the home directory. Directories holding programs that other tools
/// run later (`~/.cargo/bin`, `~/go/bin`, `~/.local/bin`, `~/.npm/_npx`) are deliberately absent.
#[cfg(unix)]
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
#[cfg(unix)]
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
    cfg!(any(target_os = "linux", target_os = "macos")) && get().enabled && !FULL.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(unix)]
fn canonical_root(root: &Path) -> PathBuf {
    // A sandboxed child may already be running inside `root`; a relative rule interpreted there
    // would point below itself and silently remove the write grant.
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

/// Directories and files a sandboxed command may write.
#[cfg(unix)]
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
pub fn command_blocking(root: &Path, cmd: &str, grant: Grant) -> Result<std::process::Command> {
    #[cfg(windows)]
    {
        let _ = (root, grant);
        anyhow::ensure!(!get().enabled, "no Windows sandbox backend; use --no-sandbox only for trusted commands");
    }
    #[cfg(unix)]
    {
        let root = canonical_root(root);
        let root = root.as_path();
        let s = get();
        let net = grant.network || s.network;
        if active() {
            #[cfg(target_os = "linux")]
            {
                let (exe, protect) = linux_launcher(s, grant)?;
                let mut c = crate::child_env::command(exe);
                c.arg("__sandbox").arg(root).arg(if net { "1" } else { "0" }).arg(protect).arg("").arg(cmd);
                if net {
                    c.env("EVIQ_MANAGED_NETWORK_DIR", crate::config::data_dir()?.join("network"));
                }
                return Ok(c);
            }
            #[cfg(target_os = "macos")]
            {
                let mut c = crate::child_env::command("/usr/bin/sandbox-exec");
                c.arg("-p").arg(seatbelt(root, net, grant.git_write, s.protect, None)).args(["bash", "-c", cmd]);
                return Ok(c);
            }
        }
    }
    let mut c = crate::child_env::command("bash");
    c.arg("-c").arg(cmd);
    Ok(c)
}

/// `bash -c cmd`, wrapped in the sandbox when it is enabled and supported, with one additional
/// private directory the call may write.
pub fn command_with_writable(root: &Path, extra: Option<&Path>, cmd: &str, grant: Grant) -> Result<tokio::process::Command> {
    #[cfg(windows)]
    anyhow::ensure!(!get().enabled, "no Windows sandbox backend; use --no-sandbox only for trusted commands");
    if active() {
        return confined_command_with_writable(root, extra, cmd, grant);
    }
    let mut c = crate::child_env::async_command("bash");
    c.arg("-c").arg(cmd);
    Ok(c)
}

pub(crate) fn confined_command(root: &Path, cmd: &str) -> Result<tokio::process::Command> {
    anyhow::ensure!(active(), "sandbox unavailable");
    confined_command_with_writable(root, None, cmd, Grant::default())
}

fn confined_command_with_writable(root: &Path, extra: Option<&Path>, cmd: &str, grant: Grant) -> Result<tokio::process::Command> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let root = canonical_root(root);
        let root = root.as_path();
        let s = get();
        let net = grant.network || s.network;
        #[cfg(target_os = "linux")]
        {
            let (exe, protect) = linux_launcher(s, grant)?;
            let mut c = crate::child_env::async_command(exe);
            let extra = extra
                .map(Path::canonicalize)
                .transpose()
                .context("resolving the sandbox's private writable directory")?
                .unwrap_or_default();
            c.arg("__sandbox").arg(root).arg(if net { "1" } else { "0" }).arg(protect).arg(extra).arg(cmd);
            if net {
                c.env("EVIQ_MANAGED_NETWORK_DIR", crate::config::data_dir()?.join("network"));
            }
            Ok(c)
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = crate::child_env::async_command("/usr/bin/sandbox-exec");
            c.arg("-p").arg(seatbelt(root, net, grant.git_write, s.protect, extra)).args(["bash", "-c", cmd]);
            Ok(c)
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (root, extra, cmd, grant);
        anyhow::bail!("sandbox unavailable");
    }
}

#[cfg(target_os = "linux")]
fn linux_launcher(s: Sandbox, grant: Grant) -> Result<(PathBuf, &'static str)> {
    anyhow::ensure!(s.protect, "cannot protect workspace metadata in a mount namespace; refusing to run the command");
    let exe = std::env::current_exe().context("locating the sandbox launcher")?;
    Ok((exe, if grant.git_write { "config" } else { "all" }))
}

/// The protected paths of `root` for one call; `.git` is left out when the call may write it.
#[cfg(unix)]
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
    crate::child_env::command(exe)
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
fn make_read_only(paths: &[PathBuf], isolate_network: bool) -> std::io::Result<()> {
    make_read_only_in(paths, isolate_network, None)
}

/// The name a sandboxed command is given for the session's offline network: the holder's process
/// id and the identity of its network namespace, so a reused process id is never joined.
#[cfg(target_os = "linux")]
pub const SHARED_NET: &str = "EVIQ_SANDBOX_NET";

/// Joins the offline network held by `tag`'s process instead of making a new one. `Ok(false)`
/// means nothing was changed and the caller makes its own; an error means this process is half
/// way in and must not run anything.
#[cfg(target_os = "linux")]
fn join_net(tag: &str) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    let Some((pid, identity)) = tag.split_once(':') else { return Ok(false) };
    let Ok(pid) = pid.parse::<i32>() else { return Ok(false) };
    let (Ok(user), Ok(net)) = (std::fs::File::open(format!("/proc/{pid}/ns/user")), std::fs::File::open(format!("/proc/{pid}/ns/net")))
    else {
        return Ok(false);
    };
    // Checked on the descriptor that will be joined, not on a path that could change meanwhile.
    let held = std::fs::read_link(format!("/proc/self/fd/{}", net.as_raw_fd()));
    if held.ok().and_then(|link| link.to_str().map(|link| link == identity)) != Some(true) {
        return Ok(false);
    }
    if unsafe { libc::setns(user.as_raw_fd(), libc::CLONE_NEWUSER) } != 0 {
        return Ok(false);
    }
    if unsafe { libc::setns(net.as_raw_fd(), libc::CLONE_NEWNET) } != 0 || unsafe { libc::unshare(libc::CLONE_NEWNS) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(true)
}

/// `eviq __sandbox-net`: holds one offline network (loopback only) for a session, so a server one
/// sandboxed command starts can be reached by the next. It has no route anywhere else.
#[cfg(target_os = "linux")]
pub fn hold_net() -> ! {
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let made = unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } == 0
        && unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET) } == 0
        && std::fs::write("/proc/self/setgroups", "deny").is_ok()
        && std::fs::write("/proc/self/uid_map", format!("{uid} {uid} 1")).is_ok()
        && std::fs::write("/proc/self/gid_map", format!("{gid} {gid} 1")).is_ok()
        && crate::network::loopback_up().is_ok();
    if !made {
        std::process::exit(1);
    }
    println!("ready");
    loop {
        unsafe { libc::pause() };
    }
}

#[cfg(target_os = "linux")]
fn make_read_only_in(paths: &[PathBuf], isolate_network: bool, join: Option<&str>) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let paths: Vec<&PathBuf> = paths.iter().filter(|p| p.symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink())).collect();
    let err = std::io::Error::last_os_error;
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let namespaces = libc::CLONE_NEWNS | if isolate_network { libc::CLONE_NEWNET } else { 0 };
    let joined = match join.filter(|_| uid != 0 && isolate_network) {
        Some(tag) => join_net(tag)?,
        None => false,
    };
    let own_ns = joined || (uid == 0 && unsafe { libc::unshare(namespaces) } == 0);
    if !own_ns {
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | namespaces) } != 0 {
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
        const ST_RELATIME: libc::c_ulong = 0x1000;
        let mut flags = libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY;
        for (st_flag, ms_flag) in [
            (libc::ST_NOSUID, libc::MS_NOSUID),
            (libc::ST_NODEV, libc::MS_NODEV),
            (libc::ST_NOEXEC, libc::MS_NOEXEC),
            (libc::ST_NOATIME, libc::MS_NOATIME),
            (libc::ST_NODIRATIME, libc::MS_NODIRATIME),
            (ST_RELATIME, libc::MS_RELATIME),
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
/// `PROTECT` is `all` or `config` (everything but `.git`); `EXTRA` may be empty.
#[cfg(target_os = "linux")]
pub fn enter(args: &[String]) -> ! {
    use std::os::unix::process::CommandExt;
    if args.first().is_some_and(|a| a == "--probe") {
        let dir = std::env::temp_dir().join(format!("eviq-probe-{}", std::process::id()));
        let ok = std::fs::create_dir_all(&dir).is_ok()
            && make_read_only(std::slice::from_ref(&dir), false).is_ok()
            && std::fs::write(dir.join("x"), "").is_err();
        let _ = std::fs::remove_dir(&dir);
        std::process::exit(if ok { 0 } else { 1 });
    }
    if args.get(1).is_some_and(|net| matches!(net.as_str(), "1" | "3")) {
        match crate::network::supervise(args) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("[eviq] managed network setup failed; refusing to run the command: {e:#}");
                std::process::exit(126);
            }
        }
    }
    let [root, net, protect, extra, cmd, tail @ ..] = args else {
        eprintln!("usage: eviq __sandbox ROOT NET PROTECT EXTRA CMD");
        std::process::exit(2);
    };
    if !matches!((net.as_str(), tail), ("0", []) | ("2" | "4" | "chrome", [_, _])) {
        std::process::exit(126);
    }
    let extra = (!extra.is_empty()).then(|| Path::new(extra.as_str()));
    let managed = match tail {
        [socket, data] => Some((Path::new(socket), Path::new(data))),
        _ => None,
    };
    if net == "chrome" {
        let (socket, data) = managed.expect("managed browser arguments");
        match spawn_browser_pid_namespace(Path::new(root), protect, extra, cmd, socket, data) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("[eviq] browser sandbox setup failed; refusing to launch: {e:#}");
                std::process::exit(126);
            }
        }
    }
    // Only an offline command joins the session's offline network. The name is not passed on.
    let shared = std::env::var(SHARED_NET).ok().filter(|_| net == "0" && managed.is_none());
    // SAFETY: this entry point is still single-threaded.
    unsafe { std::env::remove_var(SHARED_NET) };
    let enforcement = mount_linux(Path::new(root), protect, managed, shared.as_deref())
        .map(|()| {
            // Offline commands still get their own loopback, so a server they start can be checked.
            if net == "0" {
                let _ = crate::network::loopback_up();
            }
        })
        .and_then(|()| enforce_linux(Path::new(root), net, extra, false));
    if let Err(e) = enforcement {
        eprintln!("[eviq] sandbox setup failed; refusing to run the command: {e:#}");
        std::process::exit(126);
    }
    if let Some((socket, _)) = managed {
        match crate::network::run_isolated(socket, cmd, net == "2") {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("[eviq] isolated network setup failed; refusing to run the command: {e:#}");
                std::process::exit(126);
            }
        }
    }
    let err = crate::child_env::command("bash").arg("-c").arg(cmd).exec();
    eprintln!("[eviq] exec bash: {err}");
    std::process::exit(127);
}

#[cfg(target_os = "linux")]
fn mount_linux(root: &Path, protect: &str, managed: Option<(&Path, &Path)>, shared: Option<&str>) -> Result<()> {
    anyhow::ensure!(root.is_absolute() && root.is_dir(), "sandbox root is not an absolute directory");
    anyhow::ensure!(matches!(protect, "all" | "config"), "invalid sandbox capabilities");
    let mut protected = protected(root, protect == "config");
    if let Some((socket, data)) = managed {
        let bridge_dir = socket.parent().context("missing bridge directory")?;
        for location in [bridge_dir, data] {
            anyhow::ensure!(location.is_absolute() && location.is_dir(), "invalid network sandbox mount");
            protected.push(location.to_path_buf());
        }
    }
    make_read_only_in(&protected, true, shared).context("setting up sandbox namespaces")
}

#[cfg(target_os = "linux")]
fn spawn_browser_pid_namespace(root: &Path, protect: &str, extra: Option<&Path>, cmd: &str, socket: &Path, data: &Path) -> Result<i32> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    mount_linux(root, protect, Some((socket, data)), None)?;
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) };
    if pidfd == -1 {
        return Err(std::io::Error::last_os_error()).context("isolating browser processes");
    }
    let parent = unsafe { OwnedFd::from_raw_fd(pidfd as i32) };
    if unsafe { libc::unshare(libc::CLONE_NEWPID) } == -1 {
        return Err(std::io::Error::last_os_error()).context("isolating browser processes");
    }
    // SAFETY: the __sandbox entry point is still single-threaded. No runtime or child helpers
    // have started, and the child exits without returning to the caller.
    let pid = unsafe { libc::fork() };
    if pid == -1 {
        return Err(std::io::Error::last_os_error()).context("starting browser namespace");
    }
    if pid == 0 {
        let result = (|| {
            // The PID namespace init cannot see its parent with getppid().
            let mut poll = libc::pollfd { fd: parent.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 || libc::poll(&mut poll, 1, 0) != 0 } {
                anyhow::bail!("cannot monitor browser namespace supervisor");
            }
            drop(parent);
            mount_browser_proc()?;
            enforce_linux(root, "4", extra, true)?;
            crate::network::run_isolated(socket, cmd, false)
        })();
        match result {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("[eviq] browser sandbox: {e:#}");
                std::process::exit(126);
            }
        }
    }
    let mut status = 0;
    while unsafe { libc::waitpid(pid, &mut status, 0) } == -1 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error.into());
        }
    }
    Ok(if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 126 })
}

#[cfg(target_os = "linux")]
fn mount_browser_proc() -> Result<()> {
    anyhow::ensure!(std::process::id() == 1, "browser must start in a private PID namespace");
    let mounted = unsafe {
        libc::mount(
            c"proc".as_ptr(),
            c"/proc".as_ptr(),
            c"proc".as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            c"subset=pid".as_ptr().cast(),
        )
    };
    if mounted == -1 {
        return Err(std::io::Error::last_os_error()).context("mounting browser-private procfs");
    }
    Ok(())
}

/// True when this process's network has loopback and no other interface.
#[cfg(target_os = "linux")]
fn only_loopback() -> bool {
    // SAFETY: the list is read up to its zero terminator and freed once.
    unsafe {
        let list = libc::if_nameindex();
        if list.is_null() {
            return false;
        }
        let (mut at, mut seen, mut alone) = (list, 0, true);
        while (*at).if_index != 0 {
            seen += 1;
            alone &= std::ffi::CStr::from_ptr((*at).if_name).to_bytes() == b"lo";
            at = at.add(1);
        }
        libc::if_freenameindex(list);
        seen == 1 && alone
    }
}

#[cfg(target_os = "linux")]
fn enforce_linux(root: &Path, net: &str, extra: Option<&Path>, browser: bool) -> Result<()> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    };

    const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;
    let version = unsafe {
        libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<libc::c_void>(), 0usize, LANDLOCK_CREATE_RULESET_VERSION)
    };
    let abi = if version >= ABI::V5 as libc::c_long { ABI::V5 } else { ABI::V3 };
    let mut rules = Ruleset::default().set_compatibility(CompatLevel::HardRequirement).handle_access(AccessFs::from_all(abi))?;
    // An offline command may use TCP only where loopback is the one interface there is: its own
    // local server and nothing beyond. Anywhere else TCP stays denied outright.
    if net == "0" && !only_loopback() {
        rules = rules.handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)?;
    }
    let mut rules = rules.create()?.add_rule(PathBeneath::new(PathFd::new("/")?, AccessFs::from_read(abi)))?;
    if browser {
        // Chromium's native sandbox writes its nested user namespace maps. Only its private,
        // PID-only procfs is writable; host PIDs and global kernel controls are not mounted.
        rules = rules.add_rule(PathBeneath::new(PathFd::new("/proc")?, AccessFs::WriteFile))?;
    }
    for path in writable(root, extra) {
        let fd = PathFd::new(&path).with_context(|| format!("opening sandbox writable path {}", path.display()))?;
        let access = if path.is_dir() { AccessFs::from_all(abi) } else { AccessFs::from_file(abi) };
        rules = rules.add_rule(PathBeneath::new(fd, access))?;
    }
    let status = rules.restrict_self().context("enforcing Landlock restrictions")?;
    require_linux_enforcement(status.ruleset, status.no_new_privs)
}

#[cfg(target_os = "linux")]
fn require_linux_enforcement(status: landlock::RulesetStatus, no_new_privs: bool) -> Result<()> {
    anyhow::ensure!(status == landlock::RulesetStatus::FullyEnforced && no_new_privs, "Landlock restrictions are not fully enforced");
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn incomplete_enforcement_cannot_launch_a_shell() {
        use landlock::RulesetStatus::*;
        assert!(require_linux_enforcement(NotEnforced, true).is_err());
        assert!(require_linux_enforcement(PartiallyEnforced, true).is_err());
        assert!(require_linux_enforcement(FullyEnforced, false).is_err());
        assert!(require_linux_enforcement(FullyEnforced, true).is_ok());
        let unavailable = Sandbox { enabled: true, network: false, protect: false };
        assert!(linux_launcher(unavailable, Grant::default()).is_err());
    }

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
