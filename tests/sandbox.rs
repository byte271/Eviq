#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn invalid_sandbox_root_never_runs_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_eviq"))
        .current_dir(dir.path())
        .arg("__sandbox")
        .arg(dir.path().join("missing"))
        .args(["0", "all", "", "touch ran"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(126));
    assert!(String::from_utf8_lossy(&output.stderr).contains("sandbox setup failed; refusing to run"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn network_denied_shell_has_no_host_network_namespace() {
    let exe = env!("CARGO_BIN_EXE_eviq");
    if !Command::new(exe).args(["__sandbox", "--probe"]).status().unwrap().success() {
        eprintln!("skipped: this host cannot create the sandbox mount namespace");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let host_namespace = std::fs::read_link("/proc/self/ns/net").unwrap();
    let output = Command::new(exe)
        .current_dir(dir.path())
        .arg("__sandbox")
        .arg(dir.path().canonicalize().unwrap())
        .args(["0", "all", "", &format!("readlink /proc/self/ns/net; ! (echo > /dev/tcp/127.0.0.1/{port})")])
        .output()
        .unwrap();
    if output.status.code() == Some(126) {
        assert!(String::from_utf8_lossy(&output.stderr).contains("sandbox setup failed; refusing to run"));
        assert!(output.stdout.is_empty());
        eprintln!("sandbox refused this host; no network command ran");
        return;
    }
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let child_namespace = std::str::from_utf8(&output.stdout).unwrap().trim();
    assert!(child_namespace.starts_with("net:["));
    assert_ne!(child_namespace, host_namespace.to_str().unwrap());
    eprintln!("verified: child namespace differs from the host and direct TCP failed");
}
