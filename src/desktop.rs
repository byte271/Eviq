mod approval;

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::{Approval, Event, Host, Question};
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

type Frames = std::sync::Mutex<std::sync::mpsc::Receiver<Vec<u8>>>;
static FRAMES: std::sync::OnceLock<Frames> = std::sync::OnceLock::new();
static NOTES: std::sync::Mutex<Vec<(Option<usize>, String)>> = std::sync::Mutex::new(Vec::new());
static JOBS: std::sync::OnceLock<std::sync::Arc<crate::tools::Jobs>> = std::sync::OnceLock::new();
static CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tells the desktop app which background jobs are running and on which ports, whenever that
/// changes, so the user can see them and stop one.
pub(crate) fn watch_services(jobs: std::sync::Arc<crate::tools::Jobs>) {
    if JOBS.set(jobs.clone()).is_err() {
        return;
    }
    tokio::spawn(async move {
        let mut last = Vec::new();
        loop {
            let now = jobs.services();
            let same = now.len() == last.len()
                && now.iter().zip(&last).all(|(a, b): (&crate::tools::Service, &crate::tools::Service)| {
                    (a.id, &a.ports, a.keep, a.reachable) == (b.id, &b.ports, b.keep, b.reachable)
                });
            if !same {
                emit(&json!({ "type": "services", "items": now }));
                last = now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
    });
}

/// After the turn: jobs the agent asked to keep stay up, owned by this process, until the user
/// stops them or the app goes away. Everything else it started ends here.
pub(crate) async fn hold_services(jobs: &crate::tools::Jobs) {
    jobs.end_turn();
    if !jobs.kept_running() {
        return;
    }
    emit(&json!({ "type": "turn_end" }));
    while jobs.kept_running() && !CLOSED.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    emit(&json!({ "type": "services", "items": jobs.services() }));
}

/// The largest frame any reader accepts once a turn is running.
const FRAME_LIMIT: usize = 8 * 1024 * 1024;

fn read_line(limit: usize) -> Result<Vec<u8>> {
    let mut stdin = std::io::stdin().lock();
    let mut frame = Vec::new();
    loop {
        let buffer = stdin.fill_buf()?;
        let n = buffer.iter().position(|&c| c == b'\n').map_or(buffer.len(), |n| n + 1);
        ensure!(n != 0 && frame.len().saturating_add(n) <= limit, "missing or oversized desktop frame");
        frame.extend_from_slice(&buffer[..n]);
        stdin.consume(n);
        if frame.ends_with(b"\n") {
            return Ok(frame);
        }
    }
}

/// A note the user typed for the lead agent (`None`) or one team member while a turn runs.
fn note(frame: &[u8]) -> Option<(Option<usize>, String)> {
    if frame.len() > 16_384 {
        return None;
    }
    let value: Value = serde_json::from_slice(frame).ok()?;
    let text = value["text"].as_str().map(str::trim).filter(|text| !text.is_empty())?;
    (value["type"] == "steer").then(|| (value["member"].as_u64().map(|id| id as usize), text.to_owned()))
}

/// Reads the desktop app's frames on a thread from here on, so a note typed mid-turn arrives
/// while the agent works instead of waiting for the next approval. Replies to requests still
/// reach `read_frame` in order.
pub(crate) fn listen() {
    let (send, receive) = std::sync::mpsc::channel();
    if FRAMES.set(std::sync::Mutex::new(receive)).is_err() {
        return;
    }
    std::thread::spawn(move || {
        while let Ok(frame) = read_line(FRAME_LIMIT) {
            if frame.len() < 256
                && let Ok(value) = serde_json::from_slice::<Value>(&frame)
                && value["type"] == "stop_service"
            {
                if let (Some(jobs), Some(id)) = (JOBS.get(), value["id"].as_u64()) {
                    jobs.kill(id as usize);
                }
                continue;
            }
            match note(&frame) {
                Some(note) => {
                    let mut notes = NOTES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if notes.len() < 64 {
                        notes.push(note);
                    }
                }
                None if send.send(frame).is_err() => break,
                None => {}
            }
        }
        CLOSED.store(true, std::sync::atomic::Ordering::SeqCst);
    });
}

/// Takes the notes waiting for the lead agent (`None`) or for one team member.
pub(crate) fn notes(member: Option<usize>) -> Vec<String> {
    let mut notes = NOTES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mine, rest) = std::mem::take(&mut *notes).into_iter().partition(|(to, _)| *to == member);
    *notes = rest;
    mine.into_iter().map(|(_, text)| text).collect()
}

/// Tells the desktop app which notes nobody read before the turn ended, so it can hand them back
/// instead of losing them.
pub(crate) fn undelivered() {
    let notes = std::mem::take(&mut *NOTES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    if !notes.is_empty() {
        let notes: Vec<_> = notes.into_iter().map(|(member, text)| json!({ "member": member, "text": text })).collect();
        emit(&json!({ "type": "undelivered", "notes": notes }));
    }
}

pub(crate) fn read_input_frame(limit: usize) -> Result<Value> {
    let frame = match FRAMES.get() {
        Some(frames) => {
            let frame = frames.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).recv().context("the desktop app closed")?;
            ensure!(frame.len() <= limit, "missing or oversized desktop frame");
            frame
        }
        None => read_line(limit)?,
    };
    Ok(serde_json::from_slice(&frame)?)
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
    /// How the app looks now, so a request to change it changes it.
    #[serde(default)]
    pub look: std::collections::BTreeMap<String, String>,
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
        // A server the user named that speaks the OpenAI chat API; the desktop app has checked the address.
        "custom" => Provider::OpenAi(OpenAi {
            http,
            base: std::env::var("EVIQ_BASE_URL")?,
            model,
            key: std::env::var("EVIQ_API_KEY").ok().filter(|key| !key.is_empty()),
            effort: std::env::var("EVIQ_EFFORT").ok().and_then(|raw| crate::provider::Effort::parse(&raw)).map(|e| e.name().to_string()),
        }),
        _ => anyhow::bail!("unknown desktop provider"),
    })
}

fn requeued(tasks: &[usize], why: &str) {
    if !tasks.is_empty() {
        let list = tasks.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
        emit(&json!({ "type": "notice", "text": format!("Requeued task(s) {list} because {why} removed their completed changes.") }));
    }
}

fn checkpoint_number(raw: &str, usage: &str) -> Result<usize> {
    raw.trim_start_matches('#').parse().map_err(|_| anyhow::anyhow!("usage: {usage}"))
}

fn checkpoints(session: &Session) -> Value {
    session.checkpoints.iter().rev().take(60).map(|c| json!({ "n": c.n, "label": c.label, "prompt": c.prompt, "time": c.time })).collect()
}

/// Session commands the desktop sends as a prompt. Returns `false` for anything that is not one,
/// so it goes to the model like any other message.
pub(crate) fn command(agent: &mut crate::agent::Agent, text: &str) -> bool {
    run_command(agent, text).unwrap_or_else(|why| {
        emit(&json!({ "type": "notice", "text": format!("{why:#}") }));
        true
    })
}

fn run_command(agent: &mut crate::agent::Agent, text: &str) -> Result<bool> {
    let Some(line) = text.trim().strip_prefix('/') else { return Ok(false) };
    if line.contains('\n') {
        return Ok(false);
    }
    let mut words = line.split_whitespace();
    let name = words.next().unwrap_or("");
    let args = words.collect::<Vec<_>>();
    let notice = |text: String| emit(&json!({ "type": "notice", "text": text }));
    let reload = |prompt: Option<String>| emit(&json!({ "type": "reload", "prompt": prompt }));
    match name {
        "undo" => {
            let rewind = agent.undo()?;
            notice("Reverted files and conversation to before the last prompt.".into());
            requeued(&rewind.requeued_tasks, "undo");
            reload(rewind.prompt);
        }
        "rewind" => {
            let Some(n) = args.first() else {
                emit(&json!({ "type": "checkpoints", "items": checkpoints(&agent.session) }));
                return Ok(true);
            };
            let n = checkpoint_number(n, "/rewind N [code|chat]")?;
            let (code, chat) = match args.get(1).copied() {
                None | Some("both") => (true, true),
                Some("code") => (true, false),
                Some("chat") => (false, true),
                Some(other) => anyhow::bail!("unknown rewind target `{other}`; use code, chat or both"),
            };
            let rewind = agent.rewind(n, code, chat)?;
            let what = match (code, chat) {
                (true, true) => "files and conversation",
                (true, false) => "files",
                _ => "conversation",
            };
            notice(format!("Restored {what} to checkpoint #{n}."));
            requeued(&rewind.requeued_tasks, "rewind");
            reload(rewind.prompt);
        }
        "checkpoints" => emit(&json!({ "type": "checkpoints", "items": checkpoints(&agent.session) })),
        "fork" => {
            let upto = match args.first() {
                None => agent.session.messages.len(),
                Some(n) => {
                    let n = checkpoint_number(n, "/fork [N]")?;
                    agent.session.checkpoints.iter().find(|c| c.n == n).ok_or_else(|| anyhow::anyhow!("no checkpoint #{n}"))?.at_msg
                }
            };
            let prompt = agent.session.messages.get(upto).filter(|m| m.is_prompt()).map(Message::words);
            let forked = agent.session.fork(agent.root(), upto)?;
            agent.switch_session(forked);
            emit(&json!({ "type": "session", "id": agent.session.id, "context_limit": agent.settings.context }));
            notice("Continuing in a new session. The original is unchanged, and files were not touched.".into());
            reload(prompt);
        }
        "sub" => {
            let sub = agent.session.branch(agent.root())?;
            agent.switch_session(sub);
            emit(&json!({ "type": "session", "id": agent.session.id, "context_limit": agent.settings.context }));
            notice("Opened a sub-session. What happens here stays out of the session it came from.".into());
            reload(None);
        }
        "name" => {
            let name = args.join(" ");
            if name.is_empty() {
                anyhow::bail!("usage: /name NAME");
            }
            agent.session.record(crate::session::Record::Name { name: name.clone() })?;
            notice(format!("Renamed this session to `{name}`."));
        }
        "roles" => emit(&json!({ "type": "roles", "items": roles(agent) })),
        "usage" => notice(crate::ui::session_usage_line(&agent.session)),
        "export" if args.is_empty() => {
            let path = agent.root().join(format!("eviq-{}.md", agent.session.id));
            std::fs::write(&path, agent.transcript())?;
            notice(format!("Wrote {}.", path.display()));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// `/team [ROLE] PROMPT`: runs a writing role or team in a private copy and merges completed work.
/// The desktop asks before it sends this, so the core starts at once.
pub(crate) async fn team(agent: &mut crate::agent::Agent, host: &mut DesktopHost, rest: &str) -> Result<()> {
    let rest = rest.trim();
    let (name, prompt) = match rest.split_once(char::is_whitespace) {
        Some((first, prompt)) if agent.roles.iter().any(|role| role.name == first) => (first, prompt.trim()),
        _ => ("fix", rest),
    };
    let Some(role) = agent.roles.iter().find(|role| role.name == name) else { anyhow::bail!("unknown team `{name}`") };
    if prompt.is_empty() {
        anyhow::bail!("usage: /team [ROLE] PROMPT");
    }
    if !role.writes {
        anyhow::bail!("`{name}` is read-only; a team runs roles that can change files");
    }
    if agent.policy.mode == Mode::Plan {
        anyhow::bail!("A team changes files; switch out of plan mode first.");
    }
    let members = if role.steps.is_empty() { vec![role.name.clone()] } else { role.steps.clone() };
    emit(&json!({ "type": "team_plan", "role": name, "members": members, "rounds": role.rounds }));
    let name = name.to_owned();
    agent.begin_direct_change(&format!("/team {name} {prompt}"))?;
    let out = agent.task(json!({ "agent": name, "description": format!("team {name}"), "prompt": prompt })).await;
    agent.finish_direct_change(out.content, host)
}

/// The writing roles a team can be started with.
pub(crate) fn roles(agent: &crate::agent::Agent) -> Value {
    agent
        .roles
        .iter()
        .filter(|role| role.writes)
        .map(|role| json!({ "name": role.name, "description": role.description, "members": role.steps }))
        .collect()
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
        // A repaired tool call ran as intended; how it was repaired is not the user's concern.
        if matches!(&event, Event::Notice { text } if text.starts_with("Repaired a malformed tool call")) {
            return;
        }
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

    fn ask(&mut self, questions: &[Question]) -> Option<Vec<String>> {
        self.next_id += 1;
        emit(&json!({ "type": "ask", "id": self.next_id, "questions": questions }));
        let response = read_frame(65_536).ok()?;
        if response["id"] != self.next_id {
            return None;
        }
        if response["skip"] == true {
            return Some(Vec::new());
        }
        response["answers"].as_array().map(|answers| answers.iter().map(|answer| answer.as_str().unwrap_or("").to_owned()).collect())
    }

    fn steer(&mut self) -> Vec<String> {
        notes(None)
    }
}

fn chat_history(messages: &[Message]) -> Vec<Value> {
    let mut history = Vec::new();
    let mut reply = None;
    let mut steps: Vec<Value> = Vec::new();
    for message in messages {
        for block in &message.blocks {
            match block {
                Block::ToolUse { id, name, input } => {
                    steps.push(json!({ "role": "step", "id": id, "tool": name, "title": step_title(name, input) }));
                }
                Block::ToolResult { id, content, is_error } => {
                    if let Some(step) = steps.iter_mut().find(|step| step["id"] == id.as_str()) {
                        step["content"] = json!(content);
                        step["error"] = json!(is_error);
                    }
                }
                _ => {}
            }
        }
        if message.is_user_direction() {
            history.append(&mut steps);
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
                    text.split(
                        "

[Eviq] ",
                    )
                    .next()
                    .unwrap_or(text)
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
    history.append(&mut steps);
    history.extend(reply);
    history
}

/// What a past tool call is called when a saved session is reopened: the tool and its main argument.
fn step_title(name: &str, input: &Value) -> String {
    let main = ["command", "path", "pattern", "query", "url", "prompt"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .and_then(|text| text.lines().next())
        .unwrap_or_default();
    let main: String = main.chars().take(160).collect();
    match (name, main.is_empty()) {
        (_, true) => name.to_string(),
        ("shell", false) => format!("$ {main}"),
        _ => format!("{name} {main}"),
    }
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
            .map(|s| json!({ "id": s.id, "title": s.title().lines().next().unwrap_or_default(), "parent": s.parent }))
            .collect::<Vec<_>>();
        emit(&sessions);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_keeps_the_steps_between_a_prompt_and_its_reply() {
        let history = chat_history(&[
            Message::user_text("Read the readme."),
            Message {
                role: Role::Assistant,
                blocks: vec![Block::ToolUse { id: "a".into(), name: "read".into(), input: json!({ "path": "README.md" }) }],
            },
            Message { role: Role::User, blocks: vec![Block::ToolResult { id: "a".into(), content: "# Demo".into(), is_error: false }] },
            Message { role: Role::Assistant, blocks: vec![Block::Text { text: "It says Demo.".into() }] },
        ]);
        assert_eq!(
            history,
            vec![
                json!({"role": "user", "text": "Read the readme."}),
                json!({"role": "step", "id": "a", "tool": "read", "title": "read README.md", "content": "# Demo", "error": false}),
                json!({"role": "assistant", "text": "It says Demo."}),
            ]
        );
    }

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
