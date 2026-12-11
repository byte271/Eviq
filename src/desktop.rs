use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::agent::{Approval, Event, Host};
use crate::message::{Block, Message, Role};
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

    pub(crate) fn finish(&self, messages: &[Message]) {
        let history = chat_history(messages);
        let text = history.last().filter(|entry| entry["role"] == "assistant").and_then(|entry| entry["text"].as_str());
        emit(&json!({ "type": "response_final", "text": text }));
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

    fn begin_response(&mut self) {
        emit(&json!({ "type": "response_start" }));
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

fn chat_history(messages: &[Message]) -> Vec<Value> {
    let mut history = Vec::new();
    let mut reply = None;
    for message in messages {
        if message.is_user_direction() {
            history.extend(reply.take());
            let text = message
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Text { text } => Some(text),
                    _ => None,
                })
                .next()
                .map_or("", |text| {
                    let text = text.strip_prefix("[Eviq] The user added while you worked: ").unwrap_or(text);
                    text.split("\n\n[Eviq] ").next().unwrap_or(text)
                });
            if !text.trim().is_empty() {
                history.push(json!({ "role": Role::User, "text": text }));
            }
        } else if message.role == Role::Assistant && message.tool_uses().next().is_none() {
            let text = message.text();
            if !text.trim().is_empty() {
                reply = Some(json!({ "role": Role::Assistant, "text": text }));
            }
        }
    }
    history.extend(reply);
    history
}

pub(crate) fn sessions(dir: &Path, id: Option<&str>) -> Result<()> {
    if let Some(id) = id {
        ensure!(!id.is_empty() && id.len() <= 80 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'), "invalid session ID");
        let s = Session::read(&dir.join(format!("{id}.jsonl")))?;
        emit(&chat_history(&s.messages));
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
    fn replay_shows_only_the_latest_reply_to_each_user_message() {
        let assistant = |text: &str| Message { role: Role::Assistant, blocks: vec![Block::Text { text: text.into() }] };
        let mut prompt = Message::user_text("Change a file.\n\n[Eviq] Workspace context");
        prompt.blocks.push(Block::Text { text: "[Eviq] Task reminder".into() });
        let history = chat_history(&[
            prompt,
            assistant("## Ready for review"),
            Message::user_text("[Eviq] Run the project check."),
            assistant("## Ready for review"),
            Message::user_text("[Eviq] Fix the reviewer feedback."),
            assistant("## Verified"),
            Message::user_text("Thanks"),
            assistant("You're welcome."),
        ]);
        assert_eq!(
            history,
            vec![
                json!({"role": "user", "text": "Change a file."}),
                json!({"role": "assistant", "text": "## Verified"}),
                json!({"role": "user", "text": "Thanks"}),
                json!({"role": "assistant", "text": "You're welcome."}),
            ],
        );
    }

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
