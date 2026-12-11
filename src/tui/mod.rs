//! The interactive interface. The screen runs on its own thread and owns the terminal; the agent
//! runs here and talks to it over channels. Approvals and questions block the agent until the
//! user answers a card on screen. Lines handed over with "send now" wait in `steer` until the
//! agent's next step.

mod app;
mod block;
mod command;
mod input;
pub mod keys;
mod markdown;
mod motion;
mod text;
mod theme;

use std::sync::mpsc::{Sender, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use serde_json::Value;

use crate::agent::{Agent, Approval, Event, Host, Question};
use crate::cancel::Cancel;
use crate::message::Role;
use crate::provider::Effort;
pub use block::Tone;
use block::{Block, Body, Call, Done};

pub enum ToUi {
    Event(Event),
    /// A turn started; firing the token interrupts it.
    Busy(Cancel),
    Ended {
        error: Option<String>,
        interrupted: bool,
    },
    Ask(Ask),
    Note(Tone, String),
    Panel {
        title: String,
        body: String,
        mono: bool,
        open: bool,
    },
    Shell(ShellOut),
    Status(Status),
    /// Text to put back in the input box, e.g. the prompt an /undo removed.
    Prefill(String),
    /// Output that follows belongs to a /btw side question, until `Aside(false)`.
    Aside(bool),
    /// A message sent from outside the input box, such as the prompt on the command line.
    Echo(String),
    /// The whole conversation, after switching to another session.
    Replay(Vec<Block>),
    /// A habit the scout noticed and verified, for the user to confirm or dismiss.
    Habit(crate::scout::Habit),
    Diffs {
        title: String,
        files: Vec<(String, String, String)>,
        open: bool,
    },
}

pub enum ShellOut {
    Start { cmd: String, private: bool },
    Line(String),
    End(String),
}

pub enum Ask {
    Approve { tool: String, title: String, detail: String, hint: String, reply: SyncSender<Approval> },
    Questions { questions: Vec<Question>, reply: SyncSender<Option<Vec<String>>> },
    Confirm { title: String, body: String, reply: SyncSender<bool> },
    Pick { title: String, options: Vec<String>, reply: SyncSender<Option<usize>> },
}

pub enum FromUi {
    Submit(String),
    Quit,
}

#[derive(Clone, Default)]
pub struct Status {
    pub model: String,
    pub mode: String,
    pub mode_label: Option<&'static str>,
    pub ecosystem: crate::ecosystem::Ecosystem,
    pub name: Option<String>,
    /// Session id, so a terminal tab can be told apart from another Eviq.
    pub id: String,
    /// Session name, or the first prompt, for the tab before a new request exists.
    pub topic: String,
    pub effort: Option<Effort>,
    pub context: (usize, usize),
    pub computer: bool,
    pub root: String,
    /// Watch mode is on.
    pub watching: bool,
}

/// The agent's side of the bridge.
pub struct Bridge {
    tx: Sender<ToUi>,
    steer: Arc<Mutex<Vec<String>>>,
}

impl Bridge {
    pub fn send(&self, m: ToUi) {
        let _ = self.tx.send(m);
    }

    /// A sender for tasks that report later, such as habit suggestions.
    pub fn sender(&self) -> Sender<ToUi> {
        self.tx.clone()
    }

    pub fn note(&self, tone: Tone, text: impl Into<String>) {
        self.send(ToUi::Note(tone, text.into()));
    }

    /// Puts a card on screen and waits for the answer; `None` when the screen is gone.
    fn wait<T>(&self, make: impl FnOnce(SyncSender<T>) -> Ask) -> Option<T> {
        let (reply, answer) = sync_channel(1);
        self.send(ToUi::Ask(make(reply)));
        answer.recv().ok()
    }

    pub fn confirm(&self, title: &str, body: &str) -> bool {
        self.wait(|reply| Ask::Confirm { title: title.into(), body: body.into(), reply }).unwrap_or(false)
    }

    pub fn pick(&self, title: &str, options: Vec<String>) -> Option<usize> {
        self.wait(|reply| Ask::Pick { title: title.into(), options, reply }).flatten()
    }
}

impl Host for Bridge {
    fn event(&mut self, e: Event) {
        self.send(ToUi::Event(e));
    }

    fn confirm_shell_risk(&mut self, input: &Value, risk: &str) -> std::result::Result<(), String> {
        let commands = crate::policy::shell_commands(input).join("\n");
        let network = if input["network"] == true { "requested; destinations not verified" } else { "no new network grant requested" };
        let body = format!(
            "Command:\n{commands}\n\nRisk: High\nWhy approval is needed: {risk}\nNetwork: {network}\nAffected files and services depend on the command and environment.\nThis approval applies only to this run."
        );
        if self.confirm("Approve high-risk shell command?", &body) {
            Ok(())
        } else {
            Err("The user did not approve the high-risk command.".into())
        }
    }

    fn approve(&mut self, tool: &str, title: &str, input: &Value) -> Approval {
        let commands = crate::policy::shell_commands(input);
        let cmd = commands.first().copied();
        let detail = if tool == "shell" && commands.len() > 1 {
            commands.join("\n")
        } else {
            cmd.map_or_else(|| preview(tool, input).unwrap_or_default(), str::to_string)
        };
        let hint = if tool == "shell" {
            match crate::policy::shell_rules(input) {
                Some(rules) if rules.len() == 1 => format!("always `{}`", rules[0]),
                Some(_) => "always these shell rules".into(),
                None => "approval applies only to this run".into(),
            }
        } else {
            format!("always {}", crate::policy::rule(tool, input))
        };
        self.wait(|reply| Ask::Approve { tool: tool.into(), title: title.into(), detail, hint, reply })
            .unwrap_or_else(|| Approval::Deny("the interface closed".into()))
    }

    fn ask(&mut self, questions: &[Question]) -> Option<Vec<String>> {
        self.wait(|reply| Ask::Questions { questions: questions.to_vec(), reply }).flatten()
    }

    fn steer(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.steer.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// What a change would do, for an approval card: `-` lines go, `+` lines come.
fn preview(tool: &str, input: &Value) -> Option<String> {
    let lines = |prefix: &str, text: &str, max: usize| {
        let all: Vec<&str> = text.lines().collect();
        let mut out: Vec<String> = all.iter().take(max).map(|l| format!("{prefix}{l}")).collect();
        if all.len() > max {
            out.push(format!("  … {} more lines", all.len() - max));
        }
        out
    };
    let mut out = Vec::new();
    match tool {
        "write" => out.extend(lines("+ ", input.get("content")?.as_str()?, 14)),
        "apply_patch" => {
            let patch = ["input", "patch", "diff"].iter().find_map(|k| input.get(*k).and_then(Value::as_str))?;
            out.extend(patch.lines().filter(|l| !l.starts_with("*** Begin") && !l.starts_with("*** End")).take(24).map(str::to_string));
        }
        "edit" => {
            for op in input.get("edits")?.as_array()?.iter().take(4) {
                let s = |k: &str| op.get(k).and_then(Value::as_str);
                if let (Some(old), Some(new)) = (s("old"), s("new")) {
                    out.extend(lines("- ", old, 8));
                    out.extend(lines("+ ", new, 8));
                } else if let Some(text) = s("text") {
                    match (op.get("range").and_then(Value::as_array), s("after")) {
                        (Some(r), _) => out.push(format!(
                            "  replace lines {} to {}:",
                            r.first().and_then(Value::as_str).and_then(|a| a.split(':').next()).unwrap_or("?"),
                            r.get(1).and_then(Value::as_str).and_then(|a| a.split(':').next()).unwrap_or("?")
                        )),
                        (None, Some(a)) => out.push(format!("  insert after line {}:", a.split(':').next().unwrap_or("?"))),
                        _ => {}
                    }
                    out.extend(lines("+ ", text, 8));
                }
            }
        }
        _ => return None,
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

pub fn status(agent: &Agent) -> Status {
    let s = &agent.session;
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = s.path();
    Status {
        model: agent.provider.label(),
        mode: command::mode_name(agent.policy.mode).into(),
        mode_label: agent.settings.ecosystem.approval_label(agent.policy.mode),
        ecosystem: agent.settings.ecosystem,
        name: s.name.clone(),
        id: s.id.clone(),
        topic: s.title().lines().next().unwrap_or("").trim().to_string(),
        effort: agent.provider.effort_level(),
        context: (crate::context::size(&crate::context::project(s)), agent.settings.context),
        computer: agent.tools.get("computer").is_some(),
        root: agent.root().display().to_string(),
        watching: WATCHING.load(std::sync::atomic::Ordering::SeqCst),
    }
}

/// The conversation so far, for a resumed session.
pub fn replay(agent: &Agent) -> Vec<Block> {
    let mut out = Vec::new();
    for m in &agent.session.messages {
        match m.role {
            Role::User if m.is_prompt() => out.push(Block::new(Body::User(m.words()))),
            Role::Assistant => {
                let text = m.text();
                if !text.trim().is_empty() {
                    out.push(Block::new(Body::Reply(text)));
                }
                for (id, name, input) in m.tool_uses() {
                    let title = agent.tools.get(name).map_or_else(|| name.to_string(), |t| t.title(input));
                    let done = Done { summary: String::new(), error: false, content: String::new(), lines: 0, diff: None, secs: 0.0 };
                    let call = Call { id: id.into(), tool: name.into(), title, started: std::time::Instant::now(), done: Some(done) };
                    match out.last_mut().map(|b| &mut b.body) {
                        Some(Body::Calls(calls)) if block::explores(name) && calls.iter().all(|c| block::explores(&c.tool)) => {
                            calls.push(call)
                        }
                        _ => out.push(Block::closed(Body::Calls(vec![call]))),
                    }
                }
            }
            Role::User => {}
        }
    }
    if !out.is_empty() {
        out.push(Block::new(Body::Note(Tone::Quiet, format!("resumed {}\n{}", agent.session.id, agent.session.resume_card()))));
    }
    out
}

/// Set when the terminal closes or Eviq is told to stop (SIGHUP, SIGTERM); the screen stops
/// drawing and the process exits from the signal handler.
pub static SHUTDOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The running turn, for the signal handler to interrupt.
static TURN: Mutex<Option<Cancel>> = Mutex::new(None);
/// The current session's log, so a stop between tasks counts as a clean exit.
static LOG: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);
/// Whether watch mode is on, for the status line.
pub(crate) static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn turn(c: Option<Cancel>) {
    *TURN.lock().unwrap_or_else(|e| e.into_inner()) = c;
}

/// Stops Eviq after SIGHUP or SIGTERM. A running task is interrupted, which kills its commands,
/// and its session stays marked as interrupted so the next start offers to resume it; between
/// tasks the session is closed as on a normal exit. This does not wait for the screen thread,
/// which a vanished terminal can leave stuck.
async fn on_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut hup)) = (signal(SignalKind::terminate()), signal(SignalKind::hangup())) else { return };
        tokio::select! {
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        let (Ok(mut close), Ok(mut shutdown)) = (tokio::signal::windows::ctrl_close(), tokio::signal::windows::ctrl_shutdown()) else {
            return;
        };
        tokio::select! {
            _ = close.recv() => {}
            _ = shutdown.recv() => {}
        }
    }
    SHUTDOWN.store(true, std::sync::atomic::Ordering::SeqCst);
    let busy = TURN.lock().unwrap_or_else(|e| e.into_inner()).take();
    match &busy {
        Some(c) => {
            c.fire();
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        None => {
            if let Some(log) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_deref() {
                crate::session::settle(log);
            }
        }
    }
    app::restore(true);
    std::process::exit(if busy.is_some() { 1 } else { 0 });
}

/// The next report from watch mode; never, while it is off.
async fn watched(watch: &mut Result<crate::watch::Watch, String>) -> Option<crate::watch::Report> {
    match watch {
        Ok(w) => w.next().await,
        Err(_) => std::future::pending().await,
    }
}

/// The comments that appeared while Eviq worked, minus the ones it wrote itself: those whose text
/// is in its tool calls since message `mark`. After commands that restore or rewrite files, none
/// count.
fn settle(agent: &Agent, io: &mut command::Io, mark: usize, restores: bool) -> Vec<crate::watch::Marker> {
    let Ok(w) = io.watch.as_mut() else { return Vec::new() };
    let found = w.settle();
    if found.is_empty() || restores {
        return Vec::new();
    }
    fn strings(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
            Value::Object(o) => o.values().for_each(|x| strings(x, out)),
            _ => {}
        }
    }
    let mut written = String::new();
    for m in agent.session.messages.get(mark..).unwrap_or_default() {
        for (_, _, input) in m.tool_uses() {
            strings(input, &mut written);
        }
    }
    found.into_iter().filter(|m| !written.contains(&m.text)).collect()
}

/// Names of the built-in commands, which custom commands cannot take.
pub fn command_names() -> Vec<&'static str> {
    command::COMMANDS.iter().map(|c| c.0).chain(["q", "quit", "clear", "checkpoints", "?"]).collect()
}

pub async fn run(
    mut agent: Agent,
    first: Option<String>,
    keys: keys::KeyMap,
    recover: Option<std::path::PathBuf>,
    templates: Vec<crate::template::Template>,
    watch: bool,
) -> Result<()> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("the interactive interface needs a terminal; use --print for scripts and pipes");
    }
    tokio::spawn(on_stop());
    let (tx, rx) = std::sync::mpsc::channel();
    let (to_agent, mut from_ui) = tokio::sync::mpsc::unbounded_channel();
    let steer = Arc::new(Mutex::new(Vec::new()));
    let history = crate::config::data_dir().map(|d| d.join("history.jsonl")).ok();
    let init = app::Init {
        keys,
        history: history.clone(),
        root: agent.root().to_path_buf(),
        status: status(&agent),
        blocks: replay(&agent),
        steer: steer.clone(),
        draft: agent.session.dir.as_ref().map(|d| d.join("draft.txt")),
        custom: templates.iter().map(|t| (t.name.clone(), t.description.clone())).collect(),
    };
    let screen = std::thread::Builder::new().name("eviq-screen".into()).spawn(move || app::run(rx, to_agent, init))?;
    let watch = if watch { command::start_watch(agent.root()) } else { Err("watch mode is off in config.toml (`watch = false`)".into()) };
    let mut io = command::Io { ui: Bridge { tx, steer }, ran: Vec::new(), routed: None, templates, watch };
    if let Some(log) = recover {
        command::recover(&mut agent, &log, &mut io);
    }
    io.ui.send(ToUi::Status(status(&agent)));
    // Comments found right after Eviq worked wait briefly, so messages queued meanwhile go first.
    let mut found: Vec<crate::watch::Marker> = Vec::new();
    // `eviq` context comments, waiting for an `eviq!` or `eviq?`.
    let mut context: Vec<crate::watch::Marker> = Vec::new();
    let mut next = first.filter(|p| !p.trim().is_empty()).map(|p| {
        io.ui.send(ToUi::Echo(p.clone()));
        FromUi::Submit(p)
    });
    loop {
        enum Next {
            Ui(Option<FromUi>),
            Found(Vec<crate::watch::Marker>),
            Stopped(String),
            Due,
        }
        let event = match next.take() {
            Some(m) => Next::Ui(Some(m)),
            None => tokio::select! {
                biased;
                m = from_ui.recv() => Next::Ui(m),
                () = tokio::time::sleep(std::time::Duration::from_millis(600)), if !found.is_empty() => Next::Due,
                Some(r) = watched(&mut io.watch) => match r {
                    crate::watch::Report::Found(f) => Next::Found(f),
                    crate::watch::Report::Stopped(why) => Next::Stopped(why),
                },
            },
        };
        match event {
            Next::Ui(None | Some(FromUi::Quit)) => break,
            Next::Ui(Some(FromUi::Submit(line))) => {
                let mark = agent.session.messages.len();
                let restores = ["!", "/undo", "/redo", "/rewind", "/race", "/max"].iter().any(|c| line.trim_start().starts_with(c));
                if command::handle(&mut agent, line, &mut io).await.is_break() {
                    break;
                }
                found.extend(settle(&agent, &mut io, mark, restores));
            }
            Next::Found(f) => found.extend(f),
            Next::Stopped(why) => {
                WATCHING.store(false, std::sync::atomic::Ordering::SeqCst);
                io.ui.note(Tone::Warn, format!("Stopped watching for eviq comments: {why}"));
                io.ui.send(ToUi::Status(status(&agent)));
            }
            Next::Due => {
                if let Err(why) = crate::watch::require_trust(agent.root()) {
                    found.clear();
                    context.clear();
                    WATCHING.store(false, std::sync::atomic::Ordering::SeqCst);
                    io.ui.note(Tone::Warn, format!("Stopped watching for eviq comments: {why}"));
                    io.watch = Err(why);
                    io.ui.send(ToUi::Status(status(&agent)));
                    continue;
                }
                let (asks, notes): (Vec<_>, Vec<_>) = found.drain(..).partition(|m| m.kind != crate::watch::Kind::Note);
                context.extend(notes);
                if asks.is_empty() {
                    continue;
                }
                let batch = crate::watch::uncommitted(agent.root(), context.drain(..).chain(asks).collect());
                let Some(text) = crate::watch::prompt(agent.root(), &batch) else { continue };
                io.ui.send(ToUi::Echo(crate::watch::summary(&batch)));
                let mark = agent.session.messages.len();
                command::watched(&mut agent, &text, &mut io).await;
                found.extend(settle(&agent, &mut io, mark, false));
            }
        }
    }
    drop(io);
    match screen.join() {
        Ok(r) => r?,
        Err(_) => bail!("the screen thread panicked"),
    }
    let s = &agent.session;
    let name = s.name.as_deref().unwrap_or(&s.id);
    if !s.messages.is_empty() {
        println!("{} {}", crate::ui::dim("Session"), s.id);
        println!("{}", crate::ui::dim(&format!("Continue with: eviq --resume {name}")));
    }
    Ok(())
}
