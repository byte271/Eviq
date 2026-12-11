#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

/// Runs one desktop turn that tries to write `note.txt` and returns the core's event stream.
fn turn(mode: Option<&str>) -> (String, bool) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let script = dir.path().join("script.json");
    fs::write(
        &script,
        serde_json::to_vec(&serde_json::json!([
            [{"type":"tool_use","id":"1","name":"write","input":{"path":"note.txt","content":"hello\n"}}],
            [{"type":"text","text":"Finished."}]
        ]))
        .unwrap(),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_eviq"));
    command.args(["--print", "--desktop-json", "--dir"]).arg(&workspace).arg("--script").arg(script);
    if let Some(mode) = mode {
        command.args(["--mode", mode]);
    }
    let mut child = command
        .env("EVIQ_CONFIG_DIR", dir.path().join("config"))
        .env("EVIQ_DATA_DIR", dir.path().join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // The frame is the only input: a card that asks gets no answer and must fail closed.
    child.stdin.take().unwrap().write_all(b"{\"prompt\":\"Write the note.\",\"effort\":\"high\"}\n").unwrap();
    let output = child.wait_with_output().unwrap();
    (String::from_utf8_lossy(&output.stdout).into_owned(), workspace.join("note.txt").exists())
}

#[test]
fn desktop_asks_before_writing_by_default() {
    let (events, written) = turn(None);
    assert!(events.contains("\"type\":\"approval\""), "{events}");
    assert!(!written);
}

#[test]
fn desktop_guarded_mode_writes_without_asking() {
    let (events, written) = turn(Some("guarded"));
    assert!(!events.contains("\"type\":\"approval\""), "{events}");
    assert!(written);
}

#[test]
fn desktop_plan_mode_refuses_to_write() {
    let (events, written) = turn(Some("plan"));
    assert!(!events.contains("\"type\":\"approval\""), "{events}");
    assert!(!written);
}
