//! OS sandbox for every command the model runs. Commands may read anything but write only inside
//! the workspace, temp and toolchain cache directories, and get no network unless a call asks for
//! it. Linux uses Landlock through a re-exec of this binary (`eviq __sandbox`), so the restriction
//! is applied in a fresh single-threaded process; macOS uses Seatbelt (`sandbox-exec`).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Sandbox {
    pub enabled: bool,
    /// Network for calls that do not ask for it.
    pub network: bool,
}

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
    *SANDBOX.get().unwrap_or(&Sandbox { enabled: false, network: true })
}

/// Directories a sandboxed command may write besides the workspace.
fn writable(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.to_path_buf(), std::env::temp_dir(), "/tmp".into(), "/var/tmp".into(), "/dev".into()];
    if let Some(h) = dirs::home_dir() {
        for d in [".cargo", ".cache", ".npm", ".bun", ".pnpm-store", ".yarn", "go", ".gradle", ".m2", ".local/share/pnpm", "Library/Caches"]
        {
            v.push(h.join(d));
        }
    }
    v.retain(|p| p.exists());
    v.iter().filter_map(|p| p.canonicalize().ok()).collect()
}

/// `bash -c cmd`, wrapped in the sandbox when it is enabled and supported.
pub fn command(root: &Path, cmd: &str, network: bool) -> tokio::process::Command {
    let s = get();
    let net = network || s.network;
    if s.enabled && !FULL.load(std::sync::atomic::Ordering::Relaxed) {
        #[cfg(target_os = "linux")]
        if let Ok(exe) = std::env::current_exe() {
            let mut c = tokio::process::Command::new(exe);
            c.arg("__sandbox").arg(root).arg(if net { "1" } else { "0" }).arg(cmd);
            return c;
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = tokio::process::Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(seatbelt(root, net)).args(["bash", "-c", cmd]);
            return c;
        }
    }
    let mut c = tokio::process::Command::new("bash");
    c.arg("-c").arg(cmd);
    c
}

#[cfg(target_os = "macos")]
fn seatbelt(root: &Path, net: bool) -> String {
    let q = |p: &Path| format!("(subpath \"{}\")", p.display().to_string().replace('\\', "\\\\").replace('"', "\\\""));
    let mut dirs: Vec<String> = writable(root).iter().map(|p| q(p)).collect();
    dirs.push("(subpath \"/private/var/folders\")".into());
    let mut p = format!("(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* {})\n", dirs.join(" "));
    if !net {
        p.push_str("(deny network-outbound (remote ip \"*:*\"))\n(deny network-bind (local ip \"*:*\"))\n");
    }
    p
}

/// Entry point of `eviq __sandbox ROOT NET CMD`: restricts this process, then becomes bash.
#[cfg(target_os = "linux")]
pub fn enter(args: &[String]) -> ! {
    use landlock::{ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, path_beneath_rules};
    use std::os::unix::process::CommandExt;
    let [root, net, cmd] = args else {
        eprintln!("usage: eviq __sandbox ROOT NET CMD");
        std::process::exit(2);
    };
    let abi = ABI::V5;
    let applied = (|| -> Result<RulesetStatus, landlock::RulesetError> {
        let mut rs = Ruleset::default().handle_access(AccessFs::from_all(abi))?;
        if net == "0" {
            rs = rs.handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)?;
        }
        let status = rs
            .create()?
            .add_rules(path_beneath_rules(["/"], AccessFs::from_read(abi)))?
            .add_rules(path_beneath_rules(writable(Path::new(root)), AccessFs::from_all(abi)))?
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
