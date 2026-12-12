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
    frame_with_notes(dir, script, mode, resume, prompt, &[])
}

/// Like `frame`, with notes the user typed while the turn ran.
fn frame_with_notes(
    dir: &std::path::Path,
    script: Option<serde_json::Value>,
    mode: &str,
    resume: Option<&str>,
    prompt: &str,
    notes: &[serde_json::Value],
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
    for note in notes {
        line.extend(serde_json::to_vec(note).unwrap());
        line.push(b'\n');
    }
    child.stdin.take().unwrap().write_all(&line).unwrap();
    let output = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&output.stdout).lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

fn ask_frame(response: serde_json::Value) -> Vec<serde_json::Value> {
    use std::io::{BufRead, BufReader};

    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let script = dir.path().join("script.json");
    fs::write(
        &script,
        serde_json::to_vec(&serde_json::json!([
            [{"type":"tool_use","id":"1","name":"ask","input":{"questions":[{"question":"Which option?","options":["yes","no"]}]}}],
            [{"type":"text","text":"Done."}]
        ]))
        .unwrap(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_eviq"))
        .args(["--print", "--desktop-json", "--mode", "ask", "--dir"])
        .arg(&workspace)
        .arg("--script")
        .arg(script)
        .env("EVIQ_CONFIG_DIR", dir.path().join("config"))
        .env("EVIQ_DATA_DIR", dir.path().join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"{\"prompt\":\"Choose a value.\"}\n").unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut events = Vec::new();
    for line in lines {
        let event: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        if event["type"] == "ask" {
            assert_eq!(event["id"], 1);
            assert_eq!(event["questions"][0]["question"], "Which option?");
            let mut frame = serde_json::to_vec(&response).unwrap();
            frame.push(b'\n');
            stdin.write_all(&frame).unwrap();
        }
        events.push(event);
    }
    assert!(child.wait().unwrap().success(), "{events:#?}");
    events
}

fn session_id(events: &[serde_json::Value]) -> String {
    events.iter().rev().find(|event| event["type"] == "session").unwrap()["id"].as_str().unwrap().to_owned()
}

#[test]
fn desktop_ask_answers_the_model_question() {
    let events = ask_frame(serde_json::json!({"id": 1, "answers": ["yes"]}));
    assert!(
        events.iter().any(|event| {
            event["type"] == "result" && event["outcome"]["content"].as_str().is_some_and(|text| text.contains("Q: Which option?\nA: yes"))
        }),
        "{events:#?}"
    );
}

#[test]
fn desktop_ask_skip_records_no_answer() {
    let events = ask_frame(serde_json::json!({"id": 1, "skip": true}));
    assert!(
        events.iter().any(|event| {
            event["type"] == "result"
                && event["outcome"]["content"].as_str().is_some_and(|text| text.contains("Q: Which option?\nA: (no answer)"))
        }),
        "{events:#?}"
    );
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

#[test]
fn desktop_team_member_shows_its_session_and_reads_a_note_sent_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let script = serde_json::json!([
        [{"type":"text","text":"Explored: create team.txt."}],
        [{"type":"tool_use","id":"1","name":"write","input":{"path":"team.txt","content":"done\n"}}],
        [{"type":"text","text":"Implemented team.txt."}],
        [{"type":"text","text":"Verification passed."}],
        [{"type":"text","text":"Tests passed."}],
        [{"type":"text","text":"The change is correct.\nVERDICT: approve"}]
    ]);
    let notes = [
        serde_json::json!({"type":"steer","member":1,"text":"Keep the file to one line."}),
        serde_json::json!({"type":"steer","member":99,"text":"Nobody reads this."}),
    ];
    let events = frame_with_notes(dir.path(), Some(script), "ask", None, "/team Create team.txt", &notes);
    let log = |id: u64, kind: &str| -> Vec<&serde_json::Value> {
        events.iter().filter(|event| event["type"] == "team_log" && event["id"] == id && event["kind"] == kind).collect()
    };
    assert!(log(0, "brief")[0]["text"].as_str().unwrap().contains("Create team.txt"), "{events:?}");
    assert!(log(0, "report")[0]["text"].as_str().unwrap().contains("Explored"));
    let call = log(1, "call")[0];
    assert!(call["text"].as_str().unwrap().starts_with("write"), "{call}");
    assert!(log(1, "result").iter().any(|result| result["call"] == call["call"] && result["ok"] == true));
    assert_eq!(log(1, "user")[0]["text"], "Keep the file to one line.");
    assert!(log(0, "user").is_empty(), "a note for one member must not reach another");
    let lost = events.iter().find(|event| event["type"] == "undelivered").expect("unread notes are handed back");
    assert_eq!(lost["notes"], serde_json::json!([{"member": 99, "text": "Nobody reads this."}]));
    assert!(dir.path().join("workspace/team.txt").exists());
}

#[test]
fn desktop_sub_session_is_listed_under_its_parent() {
    let dir = tempfile::tempdir().unwrap();
    let script = serde_json::json!([[{"type":"text","text":"Hello."}]]);
    let id = session_id(&frame(dir.path(), Some(script), "ask", None, "Say hello."));
    let sub = session_id(&frame(dir.path(), None, "ask", Some(&id), "/sub"));
    assert_ne!(sub, id);

    let output = Command::new(env!("CARGO_BIN_EXE_eviq"))
        .args(["--dir"])
        .arg(dir.path().join("workspace"))
        .arg("desktop-session")
        .env("EVIQ_CONFIG_DIR", dir.path().join("config"))
        .env("EVIQ_DATA_DIR", dir.path().join("data"))
        .output()
        .unwrap();
    let list: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    let parent_of = |id: &str| list.iter().find(|item| item["id"] == id).expect("listed")["parent"].clone();
    assert_eq!(parent_of(&sub), id.as_str());
    assert!(parent_of(&id).is_null());
}

#[test]
fn desktop_side_question_is_answered_and_left_out_of_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let script = serde_json::json!([[{"type":"text","text":"Hello."}]]);
    let id = session_id(&frame(dir.path(), Some(script), "ask", None, "Say hello."));
    let log = || {
        let sessions = walk(&dir.path().join("data"));
        fs::read_to_string(sessions.iter().find(|path| path.to_string_lossy().contains(&id)).expect("session log")).unwrap()
    };
    let before = log().matches("\"t\":\"msg\"").count();

    let script = serde_json::json!([[{"type":"text","text":"A greeting."}]]);
    let events = frame(dir.path(), Some(script), "ask", Some(&id), "/btw What was that?");
    let kinds = events.iter().filter_map(|event| event["type"].as_str()).collect::<Vec<_>>();
    let on = events.iter().position(|event| event["type"] == "aside" && event["on"] == true).expect("aside opens");
    let off = events.iter().position(|event| event["type"] == "aside" && event["on"] == false).expect("aside closes");
    let said =
        events[on..off].iter().filter(|event| event["type"] == "text").filter_map(|event| event["text"].as_str()).collect::<String>();
    assert_eq!(said, "A greeting.", "{kinds:?}");
    assert_eq!(log().matches("\"t\":\"msg\"").count(), before, "a side question adds no message");
    assert!(!log().contains("What was that?"));
}

/// The agent starts a server and asks to keep it. The core reports its port, ends the turn, stays
/// to hold the server, and stops it when the user says so.
#[cfg(target_os = "linux")]
#[test]
fn desktop_kept_server_is_reported_held_after_the_turn_and_stopped_on_request() {
    use std::io::{BufRead, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let script = serde_json::json!([
        [{"type":"tool_use","id":"1","name":"shell","input":{
            "command": format!("exec python3 -m http.server {port} --bind 127.0.0.1"), "background": true, "keep": true, "timeout": 1}}],
        [{"type":"tool_use","id":"2","name":"shell","input":{"command":"sleep 600","background":true,"timeout":1}}],
        [{"type":"text","text":"The preview is up."}]
    ]);
    let path = dir.path().join("script.json");
    fs::write(&path, serde_json::to_vec(&script).unwrap()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_eviq"))
        .args(["--print", "--desktop-json", "--mode", "full", "--dir"])
        .arg(&workspace)
        .arg("--script")
        .arg(path)
        .env("EVIQ_CONFIG_DIR", dir.path().join("config"))
        .env("EVIQ_DATA_DIR", dir.path().join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"{\"prompt\":\"Start the preview.\"}\n").unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<serde_json::Value>(&lines.next()?.ok()?).ok();
    let (mut seen, mut ended, mut job) = (false, false, 0);
    while let Some(event) = next() {
        if event["type"] == "services" {
            let items = event["items"].as_array().unwrap();
            if let Some(kept) = items.iter().find(|item| item["keep"] == true && item["ports"] == serde_json::json!([port])) {
                seen = true;
                job = kept["id"].as_u64().unwrap();
                eprintln!("reachable from the host: {}", kept["reachable"]);
            }
            // Once the turn is over only the kept server is left; the other job ended with it.
            if ended && seen && items.len() == 1 {
                break;
            }
        }
        ended |= event["type"] == "turn_end";
    }
    assert!(seen && ended, "the kept server's port is reported and the core stays after the turn");
    stdin.write_all(format!("{{\"type\":\"stop_service\",\"id\":{job}}}\n").as_bytes()).unwrap();
    let mut last = serde_json::Value::Null;
    while let Some(event) = next() {
        last = event;
    }
    assert_eq!(last["items"], serde_json::json!([]), "stopping it empties the list");
    assert!(child.wait().unwrap().success());
    drop(stdin);
}

/// A server started inside the sandbox has its own network. The user still opens it on this
/// machine's loopback, the sandboxed command can reach it too, and it stays up when left listening.
#[cfg(target_os = "linux")]
#[test]
fn desktop_sandboxed_server_is_passed_through_to_this_machine() {
    use std::io::{BufRead, BufReader, Read};
    let protect = Command::new(env!("CARGO_BIN_EXE_eviq")).args(["__sandbox", "--probe"]).status().unwrap().success();
    if !protect {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("index.html"), "hello from the sandbox").unwrap();
    fs::write(
        workspace.join("wait_page.py"),
        r#"import sys, time, urllib.request
for _ in range(40):
    try:
        print(urllib.request.urlopen(sys.argv[1], timeout=1).read().decode())
        break
    except Exception:
        time.sleep(0.25)
else:
    raise SystemExit(1)
"#,
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    // Something of the user's on this machine's loopback. The sandbox must not reach it.
    let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let private = host.local_addr().unwrap().port();
    let script = serde_json::json!([
        [{"type":"tool_use","id":"1","name":"shell","input":{
            "command": format!("exec python3 -m http.server {port} --bind 127.0.0.1"), "background": true, "timeout": 2}}],
        [{"type":"tool_use","id":"2","name":"shell","input":{
            "command": format!("python3 wait_page.py http://127.0.0.1:{port}/index.html")}}],
        [{"type":"tool_use","id":"3","name":"shell","input":{
            "command": format!("python3 -c \"import socket; socket.create_connection(('127.0.0.1', {private}), 2); print('reached the host')\"; python3 -c \"import socket; socket.create_connection(('1.1.1.1', 443), 2); print('reached the internet')\"; true")}}],
        [{"type":"text","text":"The preview is up."}]
    ]);
    let path = dir.path().join("script.json");
    fs::write(&path, serde_json::to_vec(&script).unwrap()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_eviq"))
        .args(["--print", "--desktop-json", "--mode", "auto", "--dir"])
        .arg(&workspace)
        .arg("--script")
        .arg(path)
        .env("EVIQ_CONFIG_DIR", dir.path().join("config"))
        .env("EVIQ_DATA_DIR", dir.path().join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"{\"prompt\":\"Start the preview.\"}\n").unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<serde_json::Value>(&lines.next()?.ok()?).ok();
    let (mut inside, mut ended, mut job, mut escaped) = (false, false, None, false);
    let mut outputs = Vec::new();
    while let Some(event) = next() {
        if event["type"] == "result"
            && let Some(text) = event["outcome"]["content"].as_str()
        {
            outputs.push(text.to_string());
            inside |= text.contains("hello from the sandbox");
            escaped |= text.contains("reached the");
        }
        ended |= event["type"] == "turn_end";
        if ended && event["type"] == "services" {
            let item = &event["items"][0];
            if item["keep"] == true && item["reachable"] == true && item["ports"] == serde_json::json!([port]) {
                job = item["id"].as_u64();
                break;
            }
        }
    }
    assert!(inside, "a sandboxed command reaches the sandboxed server on loopback; outputs: {}", outputs.join("\n---\n"));
    assert!(!escaped, "the sandbox reaches neither this machine's loopback nor the internet");
    let job = job.expect("the server left listening is kept and reachable");
    let mut page = String::new();
    let mut conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    conn.write_all(b"GET /index.html HTTP/1.0\r\n\r\n").unwrap();
    conn.read_to_string(&mut page).unwrap();
    assert!(page.ends_with("hello from the sandbox"), "{page}");
    stdin.write_all(format!("{{\"type\":\"stop_service\",\"id\":{job}}}\n").as_bytes()).unwrap();
    while next().is_some() {}
    assert!(child.wait().unwrap().success());
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "the port closes with the server");
    drop(stdin);
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|entry| if entry.path().is_dir() { walk(&entry.path()) } else { vec![entry.path()] })
        .collect()
}
