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
