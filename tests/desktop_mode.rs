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

/// Runs one desktop frame against a workspace and data directory that outlive the turn.
fn frame(
    dir: &std::path::Path,
    script: Option<serde_json::Value>,
    mode: &str,
    resume: Option<&str>,
    prompt: &str,
) -> Vec<serde_json::Value> {
    let workspace = dir.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let path = dir.join("script.json");
    fs::write(&path, serde_json::to_vec(&script.unwrap_or_else(|| serde_json::json!([]))).unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_eviq"));
    command.args(["--print", "--desktop-json", "--mode", mode, "--dir"]).arg(&workspace).arg("--script").arg(path);
    if let Some(id) = resume {
        command.args(["--resume", id]);
    }
    let mut child = command
        .env("EVIQ_CONFIG_DIR", dir.join("config"))
        .env("EVIQ_DATA_DIR", dir.join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = serde_json::to_vec(&serde_json::json!({ "prompt": prompt })).unwrap();
    line.push(b'\n');
    child.stdin.take().unwrap().write_all(&line).unwrap();
    let output = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&output.stdout).lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

fn session_id(events: &[serde_json::Value]) -> String {
    events.iter().rev().find(|event| event["type"] == "session").unwrap()["id"].as_str().unwrap().to_owned()
}

#[test]
fn desktop_undo_restores_files_and_hands_back_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("workspace/note.txt");
    let script = serde_json::json!([
        [{"type":"tool_use","id":"1","name":"write","input":{"path":"note.txt","content":"hello\n"}}],
        [{"type":"text","text":"Finished."}]
    ]);
    let id = session_id(&frame(dir.path(), Some(script), "guarded", None, "Write the note."));
    assert!(note.exists());

    let events = frame(dir.path(), None, "ask", Some(&id), "/rewind");
    let list = events.iter().find(|event| event["type"] == "checkpoints").expect("checkpoint list");
    assert!(list["items"].as_array().is_some_and(|items| items.iter().any(|item| item["prompt"] == true)), "{list}");

    let events = frame(dir.path(), None, "ask", Some(&id), "/undo");
    let reload = events.iter().find(|event| event["type"] == "reload").expect("reload");
    assert_eq!(reload["prompt"], "Write the note.");
    assert!(!note.exists());

    let events = frame(dir.path(), None, "ask", Some(&id), "/undo");
    assert!(events.iter().any(|event| event["type"] == "notice" && event["text"] == "nothing to undo"), "{events:?}");
}

#[test]
fn desktop_fork_continues_in_a_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let script = serde_json::json!([[{"type":"text","text":"Hello."}]]);
    let id = session_id(&frame(dir.path(), Some(script), "ask", None, "Say hello."));
    let events = frame(dir.path(), None, "ask", Some(&id), "/fork");
    assert_ne!(session_id(&events), id);
    assert!(events.iter().any(|event| event["type"] == "reload"));
}

#[test]
fn desktop_team_reports_each_member_and_merges_the_work() {
    let dir = tempfile::tempdir().unwrap();
    let script = serde_json::json!([
        [{"type":"text","text":"Explored: create team.txt."}],
        [{"type":"tool_use","id":"1","name":"write","input":{"path":"team.txt","content":"done\n"}}],
        [{"type":"text","text":"Implemented team.txt."}],
        [{"type":"text","text":"Verification passed."}],
        [{"type":"text","text":"Tests passed."}],
        [{"type":"text","text":"The change is correct.\nVERDICT: approve"}]
    ]);
    let events = frame(dir.path(), Some(script), "ask", None, "/team Create team.txt");
    let plan = events.iter().find(|event| event["type"] == "team_plan").expect("team plan");
    let members = plan["members"].as_array().unwrap();
    assert!(members.len() > 1, "{plan}");
    for member in members {
        assert!(
            events.iter().any(|event| event["type"] == "team" && event["member"] == *member && event["state"] == "done"),
            "{member} never finished: {events:?}"
        );
    }
    assert!(events.iter().any(|event| event["type"] == "team"
        && event["state"] == "working"
        && event["detail"].as_str().is_some_and(|d| d.starts_with("write"))));
    assert!(dir.path().join("workspace/team.txt").exists());
}
