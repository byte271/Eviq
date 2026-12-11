mod approval;

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::{Approval, Event, Host};
use crate::message::{Block, Message, Role};
use crate::policy::{Mode, Policy};
use crate::provider::{Anthropic, Auth, OpenAi, Provider, Responses};
use crate::session::Session;
use crate::tools::Effect;

pub(crate) struct DesktopHost {
    next_id: u64,
    root: PathBuf,
    small: bool,
}

pub(crate) fn emit(event: &impl serde::Serialize) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, event);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

pub(crate) fn read_frame(limit: usize) -> Result<Value> {
    loop {
        let frame = read_input_frame(limit)?;
        if frame["type"] != "captcha_input" {
            return Ok(frame);
        }
    }
}

pub(crate) fn read_input_frame(limit: usize) -> Result<Value> {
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

pub(crate) async fn mcp(root: &Path) -> Result<()> {
    let request = serde_json::from_value(read_frame(32_768)?)?;
    let response = crate::mcp::manage::run(root, request).await?;
    emit(&response);
    Ok(())
}

pub(crate) fn legacy_key() -> Result<()> {
    use std::io::IsTerminal;

    ensure!(!std::io::stdin().is_terminal() && !std::io::stdout().is_terminal(), "legacy key migration requires pipes");
    let request = read_frame(8_192)?;
    let provider = request["provider"].as_str().filter(|s| matches!(*s, "anthropic" | "openai")).context("unsupported provider")?;
    match request["action"].as_str() {
        Some("status") => emit(&crate::setup::stored_key(provider).is_some()),
        Some("read") => emit(&crate::setup::stored_key(provider)),
        Some("remove") => {
            let key = request["key"].as_str().context("missing expected legacy key")?;
            crate::setup::remove_migrated_key(provider, key)?;
            emit(&true);
        }
        _ => anyhow::bail!("unknown legacy credential action"),
    }
    Ok(())
}

#[derive(Default, Deserialize)]
struct Allowances {
    commands: BTreeSet<String>,
    tools: BTreeSet<String>,
}

#[derive(Deserialize)]
pub(crate) struct Prompt {
    #[serde(rename = "prompt")]
    pub text: String,
    #[serde(default)]
    allowances: Allowances,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    pub live_computer: bool,
    #[serde(default)]
    pub host_computer: bool,
}

impl Prompt {
    pub(crate) fn apply_allowances(&self, policy: &mut Policy) {
        policy.commands.extend(self.allowances.commands.iter().cloned());
        policy.tools.extend(self.allowances.tools.iter().cloned());
    }
}

impl Prompt {
    /// The thinking depth picked in the desktop composer; anything unrecognized keeps the default.
    pub(crate) fn effort(&self) -> Option<crate::provider::Effort> {
        self.effort.as_deref().and_then(crate::provider::Effort::parse)
    }
}

pub(crate) fn read_prompt() -> Result<Prompt> {
    serde_json::from_value(read_frame(2 << 20)?).context("expected a desktop prompt")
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
        // A local server is sent a thinking depth only when the user picked one in the composer.
        "local" => Provider::OpenAi(OpenAi {
            http,
            base: "http://127.0.0.1:11434/v1".into(),
            model,
            key: None,
            effort: std::env::var("EVIQ_EFFORT").ok().and_then(|raw| crate::provider::Effort::parse(&raw)).map(|e| e.name().to_string()),
        }),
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

fn session_allowance(tool: &str, effect: Effect, input: &Value) -> Option<Policy> {
    let mut policy = Policy::new(Mode::Ask, []);
    policy.remember(tool, effect, input)?;
    Some(policy)
}

impl DesktopHost {
    pub(crate) fn new(session: &Session, context_limit: usize, root: PathBuf, small: bool) -> Self {
        emit(&json!({ "type": "session", "id": session.id, "context_limit": context_limit }));
        emit(&json!({ "type": "context", "tokens": crate::context::size(&crate::context::project(session)) }));
        Self { next_id: 0, root, small }
    }

    pub(crate) fn finish(&self, messages: &[Message]) {
        let history = chat_history(messages);
        let text = history.last().filter(|entry| entry["role"] == "assistant").and_then(|entry| entry["text"].as_str());
        emit(&json!({ "type": "response_final", "text": text }));
    }

    fn review(&mut self, tool: &str, input: &Value, effect: Effect, risk: Option<&str>, scoped: bool) -> Approval {
        self.next_id += 1;
        let allowance = if scoped && risk.is_none() { session_allowance(tool, effect, input) } else { None };
        let workspace = approval::Workspace { root: &self.root, small: self.small };
        emit(&approval::card(self.next_id, tool, input, effect, workspace, risk, allowance.is_some()));
        if let Ok(response) = read_frame(32_768)
            && response["id"] == self.next_id
        {
            match response["decision"].as_str() {
                Some("once") => return Approval::Once,
                Some("session") if let Some(allowance) = allowance => {
                    emit(&json!({ "type": "session_allowance", "commands": allowance.commands, "tools": allowance.tools }));
                    return Approval::Always;
                }
                _ => {}
            }
        }
        Approval::Deny("The desktop user did not approve this action.".into())
    }
}

impl Host for DesktopHost {
    fn event(&mut self, event: Event) {
        emit(&event);
    }

    fn begin_response(&mut self) {
        emit(&json!({ "type": "response_start" }));
    }

    fn approve(&mut self, tool: &str, _title: &str, input: &Value) -> Approval {
        self.review(tool, input, Effect::Exec, None, false)
    }

    fn approve_with_effect(&mut self, tool: &str, _title: &str, input: &Value, effect: Effect) -> Approval {
        self.review(tool, input, effect, None, true)
    }

    fn confirm_shell_risk(&mut self, input: &Value, risk: &str) -> std::result::Result<(), String> {
        match self.review("shell", input, Effect::Exec, Some(risk), false) {
            Approval::Once => Ok(()),
            _ => Err("The desktop user did not approve this high-risk command.".into()),
        }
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

pub(crate) fn session_path(dir: &Path, id: &str) -> Result<PathBuf> {
    ensure!(!id.is_empty() && id.len() <= 80 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'), "invalid session ID");
    Ok(dir.join(format!("{id}.jsonl")))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Transfer {
    Export { file: PathBuf, session: String, code: crate::transfer::Code, redact: bool },
    Import { file: PathBuf, sha256: String, key: String, apply: bool },
}

pub(crate) fn transfer(root: &Path, data: &Path, sessions: &Path) -> Result<()> {
    match serde_json::from_value::<Transfer>(read_frame(32_768)?)? {
        Transfer::Export { file, session, code, redact } => {
            let log = session_path(sessions, &session)?;
            ensure!(!crate::session::live_ids(sessions).contains(&session), "wait for the session to finish before exporting");
            emit(&crate::transfer::write_package(&file, root, data, &log, code, redact)?);
        }
        Transfer::Import { file, sha256, key, apply } => {
            emit(&crate::transfer::inspect_or_restore(&file, root, data, &sha256, key, apply)?);
        }
    }
    Ok(())
}

pub(crate) fn sessions(dir: &Path, id: Option<&str>, export: Option<&Path>) -> Result<()> {
    if let Some(id) = id {
        let s = Session::read(&session_path(dir, id)?)?;
        if let Some(path) = export {
            let mut jsonl = Vec::new();
            for action in s.actions {
                serde_json::to_writer(&mut jsonl, &action)?;
                jsonl.push(b'\n');
            }
            crate::snapshot::durable_write_new(path, &jsonl, Some(0o600))?;
            emit(&json!({"exported": true}));
        } else {
            emit(&json!({"messages": chat_history(&s.messages), "actions": s.actions}));
        }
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
        let card = approval::card(
            2,
            "shell",
            &json!({ "commands": ["one", "two"], "paths": ["work/file"], "network": true }),
            Effect::Exec,
            approval::Workspace { root: Path::new("workspace"), small: false },
            Some("Can stop or restart services or the operating system."),
            false,
        );
        assert_eq!(card["id"], 2);
        assert_eq!(card["command"], "one\ntwo");
        assert_eq!(card["files"][0]["path"], Path::new("work/file").as_os_str().to_string_lossy().as_ref());
        assert_eq!(card["risk"], "Critical");
        assert_eq!(card["network"], "Additional network access requested");
        assert_eq!(card["remember"], false);
    }

    #[test]
    fn session_approval_uses_the_same_scope_and_one_time_exceptions_as_policy() {
        let path = json!({"path":"/project/notes.txt"});
        let grant = session_allowance("edit", Effect::Write, &path).unwrap();
        assert_eq!(grant.check("edit", Effect::Write, &path), crate::policy::Verdict::Allow);
        assert_eq!(grant.check("edit", Effect::Write, &json!({"path": "/project/other.txt"})), crate::policy::Verdict::Ask);
        assert!(session_allowance("browser", Effect::Exec, &json!({"action": "login"})).is_none());
        assert!(session_allowance("shell", Effect::Exec, &json!({"command": "git status"})).is_none());
    }
}
