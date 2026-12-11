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

#[test]
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn browser_sandbox_has_private_proc_and_can_create_nested_user_namespaces() {
    use std::os::unix::fs::PermissionsExt;

    let exe = env!("CARGO_BIN_EXE_eviq");
    if !Command::new(exe).args(["__sandbox", "--probe"]).status().unwrap().success() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("check.sh");
    std::fs::write(
        &fixture,
        "#!/bin/bash -e\ntest ! -e /proc/sys\nreadlink /proc/self/ns/pid\nreadlink /proc/self/ns/net\nunshare --user --map-current-user true\n",
    )
    .unwrap();
    std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
    let launch = serde_json::json!({
        "program": fixture,
        "args": [],
        "chrome": true,
    });
    let output = Command::new(exe)
        .env("EVIQ_MANAGED_NETWORK_DIR", dir.path().join("network"))
        .arg("__sandbox")
        .arg(dir.path())
        .args(["3", "all", "", &launch.to_string()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    for (line, namespace) in stdout.lines().zip(["pid", "net"]) {
        assert!(line.starts_with(&format!("{namespace}:[")), "{line}");
        let host = std::fs::read_link(format!("/proc/self/ns/{namespace}")).unwrap();
        assert_ne!(line, host.to_str().unwrap());
    }
    assert_eq!(stdout.lines().count(), 2);
}

#[test]
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn network_granted_shell_connects_only_through_the_managed_bridge() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::time::{Duration, Instant};

    let exe = env!("CARGO_BIN_EXE_eviq");
    if !Command::new(exe).args(["__sandbox", "--probe"]).status().unwrap().success() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let network = dir.path().join("network");
    std::fs::DirBuilder::new().mode(0o700).create(&network).unwrap();
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(network.join("rules.json"))
        .unwrap()
        .write_all(br#"{"domains":{"127.0.0.1":"allow"}}"#)
        .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((mut conn, _)) => {
                    conn.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                    let mut read = BufReader::new(&conn);
                    let mut line = String::new();
                    read.read_line(&mut line).unwrap();
                    assert_eq!(line, "GET /sample HTTP/1.1\r\n");
                    while line != "\r\n" {
                        line.clear();
                        assert_ne!(read.read_line(&mut line).unwrap(), 0);
                    }
                    conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nyes").unwrap();
                    return true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < limit => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(_) => return false,
            }
        }
    });
    let cmd = format!(
        "! (echo > /dev/tcp/127.0.0.1/{port}) && \
         exec 3<> /dev/tcp/127.0.0.1/${{http_proxy##*:}} && \
         printf 'GET http://127.0.0.1:{port}/sample HTTP/1.1\\r\\nHost: 127.0.0.1:{port}\\r\\n\\r\\n' >&3 && cat <&3"
    );
    let output = Command::new(exe)
        .current_dir(dir.path())
        .env("EVIQ_MANAGED_NETWORK_DIR", &network)
        .env("EVIQ_MANAGED_NETWORK_SESSION", "fixture-session")
        .arg("__sandbox")
        .arg(dir.path().canonicalize().unwrap())
        .args(["1", "all", "", &cmd])
        .output()
        .unwrap();
    let reached = server.join().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(reached && output.stdout.ends_with(b"yes"));
    let audit = std::fs::read_to_string(network.join("connections.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = audit.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(rows.last().unwrap()["verdict"], "allowed");
    assert_eq!(rows.last().unwrap()["origin"]["session"], "fixture-session");
}
