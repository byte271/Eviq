use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::agent::{Approval, Event, Host};
use crate::provider::{Anthropic, Auth, OpenAi, Provider, Responses};
use crate::session::Session;

pub(crate) struct DesktopHost {
    next_id: u64,
}

fn emit(event: &impl serde::Serialize) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, event);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn read_frame(limit: usize) -> Result<Value> {
    let mut stdin = std::io::stdin().lock();
    let mut frame = Vec::new();
    loop {
        let buffer = stdin.fill_buf()?;
        let n = buffer.iter().position(|&c| c == b'\n').map_or(buffer.len(), |n| n + 1);
        ensure!(n != 0 && frame.len().saturating_add(n) <= limit, "missing or oversized desktop frame");
        frame.extend_from_slice(&buffer[..n]);
        stdin.consume(n);
        if frame.ends_with(b"\n") {
            return Ok(serde_json::from_slice(&frame)?);
        }
    }
}

pub(crate) fn read_prompt() -> Result<String> {
    let frame = read_frame(2 << 20)?;
    Ok(frame["prompt"].as_str().context("expected a desktop prompt")?.to_owned())
}

pub(crate) fn provider() -> Result<Provider> {
    let model = std::env::var("EVIQ_MODEL")?;
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?;
    let kind = std::env::var("EVIQ_DESKTOP_PROVIDER")?;
    Ok(match kind.as_str() {
        "local" => Provider::OpenAi(OpenAi { http, base: "http://127.0.0.1:11434/v1".into(), model, key: None, effort: None }),
        "anthropic" => Provider::Anthropic(Anthropic {
            http,
            base: "https://api.anthropic.com".into(),
            model,
            key: std::env::var("EVIQ_API_KEY")?,
            effort: None,
        }),
        "openai" => Provider::Responses(Responses {
            http,
            base: "https://api.openai.com/v1".into(),
            model,
            auth: Auth::Key(std::env::var("EVIQ_API_KEY")?),
            effort: None,
        }),
        _ => anyhow::bail!("unknown desktop provider"),
    })
}

fn approval_card(id: u64, tool: &str, title: &str, input: &Value, risk: Option<&str>) -> Value {
    let commands = input["commands"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    let command = input["command"].as_str().map_or_else(|| commands.join("\n"), str::to_owned);
    let files = input["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).chain(input["path"].as_str()).collect::<Vec<_>>();
    let description = match tool {
        "shell" => "Run the displayed command in the current workspace.",
        "write" | "edit" | "apply_patch" => "Change workspace files.",
        "read" | "find" | "grep" => "Read from the requested location.",
        "revert" => "Restore files to an earlier workspace checkpoint.",
        "task" => "Start another agent to work on a delegated task.",
        "computer" => "Interact with the computer's desktop.",
        "browser" => "Control the browser or use a browser session.",
        _ => "Run the displayed tool operation.",
    };
    let network = if let Some(url) = input["url"].as_str() {
        url
    } else if input["network"] == true {
        "Additional network access requested"
    } else {
        "No additional network access requested"
    };
    json!({
        "type": "approval", "id": id, "title": title, "command": command, "description": description,
        "reason": input["reason"].as_str().unwrap_or("The agent requested this action to continue your task."),
        "risk": risk.unwrap_or("This operation requires your explicit permission."),
        "files": files, "network": network
    })
}

impl DesktopHost {
    pub(crate) fn new(session: &Session, context_limit: usize) -> Self {
        emit(&json!({ "type": "session", "id": session.id, "context_limit": context_limit }));
        emit(&json!({ "type": "context", "tokens": crate::context::size(&crate::context::project(session)) }));
        Self { next_id: 0 }
    }

    fn review(&mut self, tool: &str, title: &str, input: &Value, risk: Option<&str>) -> bool {
        self.next_id += 1;
        emit(&approval_card(self.next_id, tool, title, input, risk));
        read_frame(32_768).is_ok_and(|decision| decision["id"] == self.next_id && decision["allow"] == true)
    }
}

impl Host for DesktopHost {
    fn event(&mut self, event: Event) {
        emit(&event);
    }

    fn approve(&mut self, tool: &str, title: &str, input: &Value) -> Approval {
        if self.review(tool, title, input, None) {
            Approval::Once
        } else {
            Approval::Deny("The desktop user did not approve this action.".into())
        }
    }

    fn confirm_shell_risk(&mut self, input: &Value, risk: &str) -> std::result::Result<(), String> {
        self.review("shell", "Review a high-risk command", input, Some(risk))
            .then_some(())
            .ok_or_else(|| "The desktop user did not approve this high-risk command.".into())
    }
}

pub(crate) fn sessions(dir: &Path, id: Option<&str>) -> Result<()> {
    if let Some(id) = id {
        ensure!(!id.is_empty() && id.len() <= 80 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'), "invalid session ID");
        let s = Session::read(&dir.join(format!("{id}.jsonl")))?;
        let history = s
            .messages
            .iter()
            .filter_map(|m| {
                let text = m.text();
                (!text.trim().is_empty()).then(|| json!({ "role": m.role, "text": text }))
            })
            .collect::<Vec<_>>();
        emit(&history);
    } else {
        let sessions = crate::session::list(dir)
            .into_iter()
            .filter_map(|path| Session::read(&path).ok())
            .map(|s| json!({ "id": s.id, "title": s.title().lines().next().unwrap_or_default() }))
            .collect::<Vec<_>>();
        emit(&sessions);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_discloses_command_batch_and_scope() {
        let card = approval_card(
            2,
            "shell",
            "Review command",
            &json!({ "commands": ["one", "two"], "paths": ["work/file"], "network": true }),
            Some("High risk"),
        );
        assert_eq!(card["id"], 2);
        assert_eq!(card["command"], "one\ntwo");
        assert_eq!(card["files"][0], "work/file");
        assert_eq!(card["risk"], "High risk");
        assert_eq!(card["network"], "Additional network access requested");
    }
}
