//! `eviq doctor`: checks what a working setup needs, one line each, and says what to fix.

use std::path::Path;

use anyhow::Result;

use crate::config::{self, Config};
use crate::ui::{dim, paint};

fn line(mark: &str, color: &str, label: &str, text: &str) {
    println!("  {} {label:<10} {text}", paint(color, mark));
}

fn good(label: &str, text: &str) {
    line("✓", "32", label, text);
}

fn warn(label: &str, text: &str) {
    line("!", "33", label, text);
}

fn bad(label: &str, text: &str) {
    line("✗", "31", label, text);
}

pub async fn run(root: &Path, data: &Path) -> Result<()> {
    println!("{} {}", paint("1", "Eviq"), dim(env!("CARGO_PKG_VERSION")));
    let file = config::config_dir().map(|d| d.join("config.toml"));
    let cfg = match (Config::load(), &file) {
        (Ok(c), Some(f)) if f.exists() => {
            good("config", &f.display().to_string());
            c
        }
        (Ok(c), _) => {
            warn("config", "no config.toml; using defaults and the environment (`eviq setup` writes one)");
            c
        }
        (Err(e), _) => {
            bad("config", &format!("{e:#}"));
            Config::default()
        }
    };

    match cfg.provider(None) {
        Ok(p) => {
            good("model", &p.label());
            match p.reach().await {
                Ok(s) => good("endpoint", &s),
                Err(e) => bad("endpoint", &format!("{e:#}; check the key and base URL, or run `eviq setup`")),
            }
        }
        Err(e) => bad("model", &format!("{}; run `eviq setup`", format!("{e:#}").lines().next().unwrap_or(""))),
    }

    sandbox(data);

    let trusted = crate::trust::is_trusted(root);
    let ext = crate::trust::extensions(root);
    match (ext.is_empty(), trusted) {
        (true, _) => good("workspace", &root.display().to_string()),
        (false, true) => good("workspace", &format!("{} (trusted: {} load)", root.display(), ext.join(", "))),
        (false, false) => warn("workspace", &format!("{} ships {}; `eviq trust add` loads them", root.display(), ext.join(", "))),
    }
    match (&cfg.check, crate::tools::test_command(root)) {
        (Some(c), _) => good("check", &format!("`{c}` runs after every change")),
        (None, Some(t)) => good("check", &format!("`check` runs `{t}`; set `check` in config.toml to run it after every change")),
        (None, None) => warn("check", "no test command found; set `check` in config.toml so Eviq can verify changes"),
    }
    let roles = crate::role::available(root, config::config_dir().as_deref(), trusted);
    match crate::skill::catalog(root, config::config_dir().as_deref(), trusted) {
        Ok(listed) => {
            let skills = listed.iter().filter(|e| e.visibility == crate::skill::Visibility::Loaded).count();
            let pending = listed.iter().filter(|e| e.visibility == crate::skill::Visibility::Pending).count();
            let summary = format!("{skills} skills, {} subagent roles", roles.len());
            if pending == 0 {
                good("skills", &summary);
            } else {
                warn(
                    "skills",
                    &format!(
                        "{summary}; {pending} external skill(s) changed or are not allowed yet; `eviq skill enable SOURCE` reviews them"
                    ),
                );
            }
        }
        Err(e) => bad("skills", &format!("{e:#}")),
    }
    if !cfg.mcp.is_empty() {
        good("mcp", &format!("{} configured: {}", cfg.mcp.len(), cfg.mcp.keys().cloned().collect::<Vec<_>>().join(", ")));
    }
    match crate::tools::WebSearch::from_env() {
        Some(s) => good("search", &format!("web_search uses {}", s.service())),
        None => warn("search", "no web_search; set BRAVE_API_KEY, TAVILY_API_KEY or SEARXNG_URL to enable it"),
    }
    match crate::browser::find() {
        Some(p) => good("browser", &format!("Chrome at {}; /chrome manages saved logins and site data", p.display())),
        None => warn("browser", "no Chrome found; /chrome can install Chrome for Testing, or set EVIQ_CHROME"),
    }
    let desktop = crate::tools::computer::readiness();
    if desktop.starts_with("Ready") {
        good("desktop", &format!("{desktop} /computer turns desktop control on"));
    } else {
        warn("desktop", &format!("desktop control: {desktop}"));
    }
    let sessions = crate::session::list(&data.join("sessions")).len();
    good("data", &format!("{} ({sessions} sessions)", data.display()));
    Ok(())
}

#[cfg(target_os = "linux")]
fn sandbox(_: &Path) {
    let Ok(exe) = std::env::current_exe() else { return bad("sandbox", "cannot find the eviq binary") };
    let Ok(root) = tempfile::tempdir() else { return bad("sandbox", "no temp directory") };
    // The sandbox says so on stderr when the kernel does not enforce Landlock.
    let out = std::process::Command::new(exe).arg("__sandbox").arg(root.path()).args(["0", "none", "", "true"]).output();
    match out {
        Ok(o) if String::from_utf8_lossy(&o.stderr).contains("Landlock is unavailable") => {
            bad("sandbox", "Landlock is not enforced on this kernel; commands can write anywhere (needs Linux 5.13+)")
        }
        Ok(o) if o.status.success() => good("sandbox", "commands can write only the workspace, temp dirs and package caches"),
        Ok(o) => bad("sandbox", &format!("the sandbox failed to start: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => bad("sandbox", &format!("the sandbox failed to start: {e}")),
    }
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let version: Vec<u32> = release.split(['.', '-']).take(2).filter_map(|p| p.trim().parse().ok()).collect();
    if version.len() == 2 && (version[0], version[1]) >= (6, 7) {
        good("network", "commands get no TCP network unless a call asks for it");
    } else {
        warn("network", &format!("kernel {} cannot block TCP for commands (needs 6.7+)", release.trim()));
    }
    if crate::sandbox::can_protect() {
        good("git", ".git and agent configuration are read-only for commands");
    } else {
        warn("git", "no mount namespaces here, so commands can write .git (hooks run outside the sandbox)");
    }
}

#[cfg(target_os = "macos")]
fn sandbox(_: &Path) {
    if Path::new("/usr/bin/sandbox-exec").exists() {
        good("sandbox", "Seatbelt confines commands; .git and agent configuration are read-only");
    } else {
        bad("sandbox", "sandbox-exec is missing; commands run unconfined");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sandbox(_: &Path) {
    warn("sandbox", "no OS sandbox on this platform yet; commands run unconfined");
}

/// Whether `program` is an executable on PATH.
pub fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(path) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&path)
        .any(|d| std::fs::metadata(d.join(program)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}
