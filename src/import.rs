//! Bring a conversation from another agent into Eviq. Everything happens locally: the source log
//! is parsed and validated, secrets are redacted, foreign tool calls become compact transcript
//! lines (their tools do not exist here), and the result is stored as an ordinary Eviq session
//! tagged with the BLAKE3 hash of the source so the same log is never imported twice.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::message::{Block, Message, Role};
use crate::redact::redact;
use crate::tools::clip;

const RESULT_CHARS: usize = 400;

#[derive(Debug)]
pub struct Found {
    pub app: &'static str,
    pub path: PathBuf,
    pub title: String,
}

/// Importable sessions recorded in `root`, newest first.
pub fn discover(root: &Path) -> Vec<Found> {
    let Some(home) = dirs::home_dir() else { return Vec::new() };
    let mut files: Vec<PathBuf> = Vec::new();
    for base in [home.join(".claude/projects"), home.join(".codex/sessions")] {
        files.extend(
            ignore::WalkBuilder::new(&base)
                .standard_filters(false)
                .build()
                .flatten()
                .map(|e| e.into_path())
                .filter(|p| p.extension().is_some_and(|x| x == "jsonl")),
        );
    }
    let mut found: Vec<(std::time::SystemTime, Found)> = files
        .into_iter()
        .filter_map(|path| {
            let text = fs::read_to_string(&path).ok()?;
            let app = detect(&text)?;
            (cwd(&text).as_deref() == Some(root)).then_some(())?;
            let title = convert(app, &text).ok()?.iter().find(|m| m.role == Role::User)?.text();
            let time = fs::metadata(&path).and_then(|m| m.modified()).ok()?;
            Some((time, Found { app, path, title: title.lines().next().unwrap_or("").to_string() }))
        })
        .collect();
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, f)| f).collect()
}

/// Parse a session log from a supported app. Returns the app name and the converted messages.
pub fn load(path: &Path) -> Result<(&'static str, Vec<Message>, String)> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let text = String::from_utf8(bytes).context("session log is not UTF-8")?;
    let app = detect(&text).context("not a Claude Code or Codex session log")?;
    let mut messages = convert(app, &text)?;
    if messages.is_empty() {
        bail!("{} contains no conversation", path.display());
    }
    let note = format!(
        "\n\n[Imported from a {app} session. Its tool calls are shown as text; they ran in {app}, not Eviq. \
         The files on disk are the truth: read them again before editing.]"
    );
    if let Some(Block::Text { text }) = messages.last_mut().and_then(|m| m.blocks.last_mut()) {
        text.push_str(&note);
    }
    Ok((app, messages, hash))
}

fn lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().filter_map(|l| serde_json::from_str(l).ok())
}

fn detect(text: &str) -> Option<&'static str> {
    lines(text).take(20).find_map(|v| {
        if v.get("sessionId").is_some() && v.get("type").is_some() {
            Some("Claude Code")
        } else if matches!(v["type"].as_str(), Some("session_meta" | "response_item")) {
            Some("Codex")
        } else {
            None
        }
    })
}

fn cwd(text: &str) -> Option<PathBuf> {
    lines(text).take(50).find_map(|v| v.get("cwd").or_else(|| v["payload"].get("cwd")).and_then(Value::as_str).map(PathBuf::from))
}

/// Builds a strictly alternating conversation, merging consecutive same-role text.
#[derive(Default)]
struct Transcript(Vec<Message>);

impl Transcript {
    fn push(&mut self, role: Role, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let text = redact(text);
        match self.0.last_mut() {
            Some(m) if m.role == role => {
                if let Some(Block::Text { text: t }) = m.blocks.last_mut() {
                    t.push_str("\n\n");
                    t.push_str(&text);
                }
            }
            _ => self.0.push(Message { role, blocks: vec![Block::Text { text }] }),
        }
    }

    fn call(&mut self, name: &str, input: &Value) {
        self.push(Role::Assistant, &format!("→ {name}: {}", brief(input)));
    }

    fn result(&mut self, output: &str, error: bool) {
        let mark = if error { "⎿ error: " } else { "⎿ " };
        self.push(Role::Assistant, &format!("{mark}{}", clip(output.trim(), RESULT_CHARS)));
    }

    fn finish(mut self) -> Vec<Message> {
        if self.0.first().is_some_and(|m| m.role == Role::Assistant) {
            self.0.insert(0, Message::user_text("(continued)"));
        }
        if self.0.last().is_some_and(|m| m.role == Role::User) {
            self.push(Role::Assistant, "(The imported session ended here.)");
        }
        self.0
    }
}

/// The argument that identifies a call, not the whole payload.
fn brief(input: &Value) -> String {
    for key in ["command", "cmd", "file_path", "path", "pattern", "url", "query", "description"] {
        match &input[key] {
            Value::String(s) => return clip(s, 300),
            Value::Array(a) => {
                let parts: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                if let Some(last) = parts.last() {
                    let shell = parts.len() > 1 && parts[0].ends_with("sh");
                    return clip(&if shell { last.to_string() } else { parts.join(" ") }, 300);
                }
            }
            _ => {}
        }
    }
    clip(&input.to_string(), 300)
}

/// Harness-injected text that is not part of the conversation.
fn noise(text: &str) -> bool {
    let t = text.trim_start();
    ["<command-", "<local-command", "<system-reminder>", "<environment_context>", "<user_instructions>", "# AGENTS.md"]
        .iter()
        .any(|p| t.starts_with(p))
        || t.starts_with("Caveat: The messages below")
}

fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn convert(app: &str, text: &str) -> Result<Vec<Message>> {
    let mut t = Transcript::default();
    if app == "Claude Code" {
        for v in lines(text) {
            if v["isSidechain"] == true || v["isMeta"] == true {
                continue;
            }
            let role = match v["type"].as_str() {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                _ => continue,
            };
            match &v["message"]["content"] {
                Value::String(s) if !noise(s) => t.push(role, s),
                Value::Array(blocks) => {
                    for b in blocks {
                        match b["type"].as_str() {
                            Some("text") if !noise(b["text"].as_str().unwrap_or("")) => t.push(role, b["text"].as_str().unwrap_or("")),
                            Some("tool_use") => t.call(b["name"].as_str().unwrap_or("tool"), &b["input"]),
                            Some("tool_result") => t.result(&content_text(&b["content"]), b["is_error"] == true),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    } else {
        for v in lines(text) {
            let p = if v["type"] == "response_item" { &v["payload"] } else { &v };
            match p["type"].as_str() {
                Some("message") => {
                    let role = match p["role"].as_str() {
                        Some("user") => Role::User,
                        Some("assistant") => Role::Assistant,
                        _ => continue,
                    };
                    for b in p["content"].as_array().into_iter().flatten() {
                        let s = b["text"].as_str().unwrap_or("");
                        if !noise(s) {
                            t.push(role, s);
                        }
                    }
                }
                Some("function_call" | "custom_tool_call") => {
                    let args = p["arguments"].as_str().or(p["input"].as_str()).unwrap_or("");
                    let input = serde_json::from_str(args).unwrap_or_else(|_| Value::String(args.into()));
                    let input = if input.is_string() { serde_json::json!({ "command": input }) } else { input };
                    t.call(p["name"].as_str().unwrap_or("tool"), &input);
                }
                Some("local_shell_call") => t.call("shell", &p["action"]),
                Some("function_call_output" | "custom_tool_call_output") => {
                    let raw = p["output"].as_str().map(str::to_string).unwrap_or_else(|| content_text(&p["output"]));
                    let out =
                        serde_json::from_str::<Value>(&raw).ok().and_then(|j| j["output"].as_str().map(str::to_string)).unwrap_or(raw);
                    t.result(&out, false);
                }
                _ => {}
            }
        }
    }
    Ok(t.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(m: &[Message]) -> Vec<Role> {
        m.iter().map(|m| m.role).collect()
    }

    #[test]
    fn claude_code_log() {
        let log = r#"{"type":"summary","summary":"x"}
{"type":"user","sessionId":"s","cwd":"/w","message":{"role":"user","content":"<command-name>/clear</command-name>"}}
{"type":"user","sessionId":"s","cwd":"/w","message":{"role":"user","content":"Fix the bug, key sk-ant-abcdefghijklmnopqrstuvwxyz"}}
{"type":"assistant","sessionId":"s","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Looking."}]}}
{"type":"assistant","sessionId":"s","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test","description":"run"}}]}}
{"type":"user","sessionId":"s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"1 failed","is_error":true}]}}
{"type":"user","sessionId":"s","isSidechain":true,"message":{"role":"user","content":"sub"}}
{"type":"assistant","sessionId":"s","message":{"role":"assistant","content":[{"type":"text","text":"Fixed."}]}}
{"type":"user","sessionId":"s","message":{"role":"user","content":"thanks"}}
{torn"#;
        assert_eq!(detect(log), Some("Claude Code"));
        assert_eq!(cwd(log), Some(PathBuf::from("/w")));
        let m = convert("Claude Code", log).unwrap();
        assert_eq!(roles(&m), [Role::User, Role::Assistant, Role::User, Role::Assistant]);
        assert!(!m[0].text().contains("sk-ant") && m[0].text().contains("[redacted secret]"));
        assert_eq!(m[1].text(), "Looking.\n\n→ Bash: cargo test\n\n⎿ error: 1 failed\n\nFixed.");
        assert_eq!(m[3].text(), "(The imported session ended here.)");
    }

    #[test]
    fn codex_log() {
        let log = r#"{"type":"session_meta","payload":{"id":"x","cwd":"/w"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"}]}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"List files"}]}}
{"type":"response_item","payload":{"type":"reasoning","summary":[]}}
{"type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"ls\"]}","call_id":"c"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"{\"output\":\"a.rs\\n\",\"metadata\":{}}"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"dup"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"One file."}]}}"#;
        assert_eq!(detect(log), Some("Codex"));
        assert_eq!(cwd(log), Some(PathBuf::from("/w")));
        let m = convert("Codex", log).unwrap();
        assert_eq!(roles(&m), [Role::User, Role::Assistant]);
        assert_eq!(m[0].text(), "List files");
        assert_eq!(m[1].text(), "→ shell: ls\n\n⎿ a.rs\n\nOne file.");
    }
}
