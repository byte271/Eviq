//! What a submitted line does on the agent's side: prompts, `!` commands, and slash commands.
//! Output goes to the screen as notes and panels; nothing here prints.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::ops::ControlFlow;

use anyhow::{Context, Result, anyhow, bail};

use super::{Bridge, ShellOut, ToUi, Tone};
use crate::agent::Agent;
use crate::policy::Mode;
use crate::prompt;
use crate::session::timestamp;
use crate::snapshot::{self, ChangeKind};
use crate::tools::{is_binary, render_plan};

/// Commands with what they take and do, for /help and completion.
pub const COMMANDS: &[(&str, &str)] = &[
    ("help", "[COMMAND|all]  short command map, or detailed feature help"),
    ("tutorial", "a ten-minute tour of Eviq"),
    ("think", "[low|medium|high|xhigh|max]  how hard the model thinks (ctrl+t cycles)"),
    ("mode", "[plan|ask|guarded|go|auto|full]  permission mode (shift+tab cycles)"),
    ("model", "NAME  switch model"),
    ("undo", "revert the last prompt: files and conversation"),
    ("redo", "put back what the last /undo or /rewind removed"),
    ("rewind", "[N] [code|chat]  list checkpoints, or restore checkpoint N"),
    ("diff", "[N]  changes since checkpoint N (default: the last prompt)"),
    ("check", "[CMD|off]  the command run after every change"),
    ("plan", "show the checklist"),
    ("focus", "[+path] [-path]  files shown fresh on every request"),
    ("context", "context usage and fold state"),
    ("compact", "fold older tool results without editing the transcript"),
    ("usage", "token usage for this session"),
    ("memory", "[rm N]  what Eviq remembers about you"),
    ("skills", "[adopt|reject SOURCE NAME]  every skill on this machine, by the tool that installed it"),
    ("btw", "QUESTION  a side question that stays out of the conversation"),
    ("race", "[N] PROMPT  N attempts in private copies; adopt the best"),
    ("max", "[N] PROMPT  Eviq Max: parallel teams plus independent review; heavy token use"),
    ("team", "[ROLE] PROMPT  run a writing subagent team; default fix"),
    ("tasks", "[plan|add|show|run/start|stop|log|done/cancel/rm]  persistent multi-session queue"),
    ("fork", "[N]  continue in a new session branched at checkpoint N"),
    ("name", "NAME  name this session for --resume"),
    ("copy", "copy the last reply"),
    ("export", "[FILE]  write the conversation as Markdown"),
    ("computer", "[on|off]  isolated Linux desktop"),
    ("chrome", "Eviq's browser: saved logins, cookies and site data, profile"),
    ("main", "ask the main model the question the scout just answered"),
    ("review", "[BRANCH]  review uncommitted changes, or everything since BRANCH"),
    ("init", "write the project instructions file (EVIQ.md) from the repository"),
    ("watch", "[on|off]  act on comments ending in eviq! or eviq? saved in any editor"),
    ("keys", "keybindings, and how to change them"),
    ("mouse", "let the mouse select text, or click to fold again (f2)"),
    ("pause", "pause Eviq and freeze its commands (ctrl+r resumes)"),
    ("resume", "continue after a pause"),
    ("new", "start a fresh conversation"),
    ("exit", "quit"),
];

pub const TIPS: &str = "\
!CMD runs a shell command; the model sees its output with your next message (!!CMD keeps it private).
@path mentions a file. While Eviq works, Enter queues a message for after the task and
send now (ctrl+s) hands it over after the current step.";

pub struct Io {
    pub ui: Bridge,
    /// Output of `!` commands, shown to the model with the next prompt.
    pub ran: Vec<String>,
    /// The last question the scout answered, and the conversation length before it, for /main.
    pub routed: Option<(usize, String)>,
    /// The user's own slash commands.
    pub templates: Vec<crate::template::Template>,
    /// Watch mode, or why it is not running.
    pub watch: Result<crate::watch::Watch, String>,
}

/// Starts watch mode for `root`, noting it for the status line.
pub fn start_watch(root: &std::path::Path) -> Result<crate::watch::Watch, String> {
    let w = crate::watch::require_trust(root).and_then(|()| {
        let locks = crate::config::data_dir().ok().map(|d| d.join("watch"));
        crate::watch::Watch::start(root.to_path_buf(), locks.as_deref())
    });
    super::WATCHING.store(w.is_ok(), std::sync::atomic::Ordering::SeqCst);
    w
}

pub fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Plan => "plan",
        Mode::Ask => "ask",
        Mode::Guarded => "guarded",
        Mode::Go => "go",
        Mode::Auto => "auto",
        Mode::Full => "full",
    }
}

/// `line` is exactly `name` or `name` followed by whitespace; returns the rest.
fn arg<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// Starts a turn: the screen shows it as busy and SIGHUP or SIGTERM can interrupt it.
fn arm(agent: &mut Agent, io: &Io) -> crate::cancel::Cancel {
    let cancel = agent.arm();
    super::turn(Some(cancel.clone()));
    io.ui.send(ToUi::Busy(cancel.clone()));
    cancel
}

pub async fn handle(agent: &mut Agent, line: String, io: &mut Io) -> ControlFlow<()> {
    let line = line.trim();
    let result = if let Some(cmd) = line.strip_prefix('!') {
        shell(agent, cmd, io).await
    } else if let Some(q) = arg(line, "/btw") {
        aside(agent, q, io).await
    } else if let Some(rest) = arg(line, "/race") {
        race(agent, rest, false, io).await
    } else if let Some(rest) = arg(line, "/max") {
        race(agent, rest, true, io).await
    } else if let Some(rest) = arg(line, "/team") {
        team(agent, rest, io).await
    } else if let Some(rest) = arg(line, "/tasks").or_else(|| arg(line, "/task")) {
        tasks(agent, rest, io).await
    } else if let Some(rest) = arg(line, "/chrome") {
        chrome(agent, rest, io).await
    } else if arg(line, "/main").is_some() {
        main_model(agent, io).await
    } else if let Some(target) = arg(line, "/review") {
        review(agent, target, io).await
    } else if arg(line, "/init").is_some() {
        let setup = (agent.settings.ecosystem != crate::ecosystem::Ecosystem::Eviq).then(|| agent.settings.ecosystem.init_prompt());
        prompt(agent, setup.as_deref().unwrap_or(INIT), io).await
    } else if let Some(text) = line.strip_prefix('/').and_then(|c| {
        let (name, rest) = c.split_once(char::is_whitespace).unwrap_or((c, ""));
        io.templates.iter().find(|t| t.name == name).map(|t| t.expand(rest))
    }) {
        prompt(agent, &text, io).await
    } else if let Some(cmd) = line.strip_prefix('/') {
        match command(agent, cmd, io).await {
            Ok(true) => return ControlFlow::Break(()),
            r => r.map(drop),
        }
    } else {
        prompt(agent, line, io).await
    };
    super::turn(None);
    if let Err(e) = result {
        io.ui.note(Tone::Bad, format!("{e:#}"));
    }
    io.ui.send(ToUi::Status(super::status(agent)));
    ControlFlow::Continue(())
}

async fn prompt(agent: &mut Agent, line: &str, io: &mut Io) -> Result<()> {
    let cancel = arm(agent, io);
    let ran: Vec<String> = std::mem::take(&mut io.ran);
    // Simple questions go to the scout first; it passes on anything it cannot answer well.
    if agent.route && agent.scout.is_some() && ran.is_empty() && crate::scout::simple(line) {
        let before = agent.session.messages.len();
        match agent.quick(line, &mut io.ui).await {
            Ok(Some(_)) => {
                io.routed = Some((before, line.to_string()));
                let scout = agent.scout.as_ref().map(|s| s.label()).unwrap_or_default();
                io.ui.send(ToUi::Ended { error: None, interrupted: false });
                io.ui.note(Tone::Quiet, format!("answered quickly by {scout} · /main asks {}", agent.provider.label()));
                habits(agent, io);
                return Ok(());
            }
            Ok(None) => io.ui.note(Tone::Quiet, "the scout handed this to the main model"),
            Err(_) if cancel.is_fired() => {
                io.ui.send(ToUi::Ended { error: None, interrupted: true });
                return Ok(());
            }
            Err(e) => io.ui.note(Tone::Warn, format!("the scout failed ({e:#}); asking the main model")),
        }
    }
    io.routed = None;
    let mut text = std::iter::once(line.to_string()).chain(ran).collect::<Vec<_>>().join("\n\n");
    if let Some(places) = crate::index::hint(agent.root(), line) {
        io.ui.note(Tone::Quiet, format!("↳ local search points to {}", places.join(", ")));
        text.push_str(&format!("\n\n[Eviq] A local search of this message points to {}. Check before relying on it.", places.join(", ")));
    }
    let result = agent.prompt(&text, &mut io.ui).await;
    let interrupted = cancel.is_fired();
    io.ui.send(ToUi::Ended { error: result.err().filter(|_| !interrupted).map(|e| format!("{e:#}")), interrupted });
    habits(agent, io);
    Ok(())
}

/// Runs the message watch mode built from comments in the code. It already says where to look,
/// and it holds code rather than the user's words, so it skips the scout and its habits.
pub async fn watched(agent: &mut Agent, text: &str, io: &mut Io) {
    let cancel = arm(agent, io);
    io.routed = None;
    let text = std::iter::once(text.to_string()).chain(io.ran.drain(..)).collect::<Vec<_>>().join("\n\n");
    let result = agent.prompt(&text, &mut io.ui).await;
    let interrupted = cancel.is_fired();
    io.ui.send(ToUi::Ended { error: result.err().filter(|_| !interrupted).map(|e| format!("{e:#}")), interrupted });
}

const INIT: &str = "Write the project instructions file for this repository. First read its build files, CI \
configuration, README and a sample of the code. Then write, in under 60 lines and with no generic advice: how to \
build, test, lint and run it (exact commands you confirmed exist), the layout (main directories and what lives in \
them), conventions visible in the code (naming, error handling, test style), and anything surprising. Write it to \
EVIQ.md, or update AGENTS.md or CLAUDE.md instead if one of them exists.";

/// The diff `/review` looks at: uncommitted changes (new files included), or everything since
/// `target`; with what to call it.
fn review_diff(root: &std::path::Path, target: &str) -> Result<(String, String)> {
    let git = |args: &[&str]| -> Result<String> {
        let out = std::process::Command::new("git").args(args).current_dir(root).output()?;
        if !out.status.success() {
            bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    if target.is_empty() {
        let mut diff = git(&["diff", "HEAD"])?;
        for path in git(&["ls-files", "--others", "--exclude-standard"])?.lines().take(20) {
            let Ok(text) = std::fs::read_to_string(root.join(path)) else { continue };
            diff.push_str(&format!("--- /dev/null\n+++ b/{path}\n"));
            for l in text.lines().take(300) {
                diff.push_str(&format!("+{l}\n"));
            }
        }
        return Ok(("the uncommitted changes".into(), diff));
    }
    let range = format!("{target}...HEAD");
    Ok((format!("the changes since {target}"), git(&["diff", &range])?))
}

/// A read-only reviewer reads a diff and reports real problems; nothing is changed.
async fn review(agent: &mut Agent, target: &str, io: &mut Io) -> Result<()> {
    let (what, diff) = review_diff(agent.root(), target.trim())?;
    if diff.trim().is_empty() {
        io.ui.note(Tone::Info, format!("Nothing to review: no {}.", what.trim_start_matches("the ")));
        return Ok(());
    }
    let diff = crate::tools::clip(&diff, 40_000);
    let cancel = arm(agent, io);
    io.ui.note(Tone::Info, format!("Reviewing {what}…"));
    let request = format!(
        "Review {what}. Report only real problems (bugs, security issues, missing or broken tests, breaking changes), \
         each with `path:line`, why it matters and a concrete fix, most severe first. Read the surrounding code to verify \
         every finding.\n\n```diff\n{diff}\n```"
    );
    let out = tokio::select! {
        o = agent.review("review", request) => Some(o),
        () = cancel.fired() => None,
    };
    io.ui.send(ToUi::Ended { error: None, interrupted: out.is_none() });
    if let Some(o) = out {
        io.ui.send(ToUi::Panel { title: format!("Review of {what}"), body: o.content, mono: false, open: true });
    }
    Ok(())
}

/// Asks the main model the question the scout last answered, in place of that answer.
async fn main_model(agent: &mut Agent, io: &mut Io) -> Result<()> {
    let Some((before, question)) = io.routed.take() else {
        bail!("/main asks the main model after the scout answered; there is nothing to ask again");
    };
    agent.session.record(crate::session::Record::Truncate { len: before })?;
    let route = agent.route;
    agent.route = false;
    let r = Box::pin(prompt(agent, &question, io)).await;
    agent.route = route;
    r
}

/// Every fourth prompt, the scout looks for lasting preferences in what the user wrote. What it
/// finds is checked against the user's own words and only saved if they confirm on screen.
fn habits(agent: &Agent, io: &Io) {
    let (Some(scout), Some(memory)) = (agent.scout.clone(), agent.memory.as_ref()) else { return };
    let said: Vec<String> = agent.session.messages.iter().filter(|m| m.is_prompt()).map(crate::message::Message::words).collect();
    if said.is_empty() || !said.len().is_multiple_of(4) {
        return;
    }
    let recent = said[said.len().saturating_sub(8)..].to_vec();
    let known = memory.render();
    let tx = io.ui.sender();
    tokio::spawn(async move {
        if let Ok(found) = crate::scout::habits(&scout, &recent, &known).await {
            for h in found {
                let _ = tx.send(ToUi::Habit(h));
            }
        }
    });
}

async fn aside(agent: &mut Agent, q: &str, io: &mut Io) -> Result<()> {
    if q.is_empty() {
        bail!("usage: /btw QUESTION");
    }
    let cancel = arm(agent, io);
    io.ui.send(ToUi::Aside(true));
    let result = agent.aside(q, &mut io.ui).await;
    io.ui.send(ToUi::Aside(false));
    let interrupted = cancel.is_fired();
    io.ui.send(ToUi::Ended { error: result.err().filter(|_| !interrupted).map(|e| format!("{e:#}")), interrupted });
    Ok(())
}

/// Runs a command the user typed after `!` in the workspace, streaming its output to the screen.
async fn shell(agent: &mut Agent, cmd: &str, io: &mut Io) -> Result<()> {
    use tokio::io::AsyncBufReadExt;
    let (private, cmd) = cmd.strip_prefix('!').map_or((false, cmd), |c| (true, c));
    let cmd = cmd.trim();
    if cmd.is_empty() {
        bail!("usage: !COMMAND (or !!COMMAND to keep the output from the model)");
    }
    let mut command = tokio::process::Command::new("sh");
    command
        .arg("-c")
        .arg(format!("exec 2>&1\n{cmd}"))
        .current_dir(agent.root())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = crate::reaper::spawn_async(&mut command)?;
    let cancel = arm(agent, io);
    let _tracked = crate::reaper::Tracked::new(child.id());
    io.ui.send(ToUi::Shell(ShellOut::Start { cmd: cmd.into(), private }));
    let mut lines = tokio::io::BufReader::new(child.stdout.take().expect("piped")).lines();
    let mut out = String::new();
    let status = loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    io.ui.send(ToUi::Shell(ShellOut::Line(l.clone())));
                    out.push_str(&l);
                    out.push('\n');
                }
                _ => break child.wait().await,
            },
            () = cancel.fired() => {
                if let Some(id) = child.id() {
                    // SAFETY: signals the process group this command was started in.
                    crate::reaper::kill(id as i32);
                }
                out.push_str("(interrupted)\n");
                break child.wait().await;
            }
        }
    };
    let code = status.ok().and_then(|s| s.code()).map_or("killed".into(), |c| c.to_string());
    io.ui.send(ToUi::Shell(ShellOut::End(code.clone())));
    io.ui.send(ToUi::Ended { error: None, interrupted: cancel.is_fired() });
    if !private {
        let out = crate::redact::redact(&crate::tools::clip(&out, 12_000));
        io.ran.push(format!("[Eviq] The user ran `{cmd}` in the workspace (exit {code}):\n```\n{}\n```", out.trim_end()));
    }
    Ok(())
}

enum TasksAction<'a> {
    List,
    Plan(&'a str),
    Add(&'a str, Vec<usize>),
    Show(usize),
    Remove(usize),
    Done(usize),
    Cancel(usize),
    Run(usize, Option<u8>),
    Start(usize, Option<u8>),
    Stop,
    Log,
}

fn dependency_list(text: &str) -> Result<Vec<usize>> {
    text.split(',').map(|id| id.trim().parse().map_err(|_| anyhow!("dependencies are comma-separated task ids"))).collect()
}

fn parse_tasks(rest: &str) -> Result<TasksAction<'_>> {
    if rest.is_empty() {
        return Ok(TasksAction::List);
    }
    if let Some(objective) = arg(rest, "plan") {
        return (!objective.is_empty()).then_some(TasksAction::Plan(objective)).ok_or_else(|| anyhow!("usage: /tasks plan PROMPT"));
    }
    if let Some(title) = arg(rest, "add") {
        let (title, deps) = match title.rsplit_once(" after ") {
            Some((title, deps)) => (title.trim(), dependency_list(deps)?),
            None => (title, Vec::new()),
        };
        return (!title.is_empty()).then_some(TasksAction::Add(title, deps)).ok_or_else(|| anyhow!("usage: /tasks add TITLE [after N,N]"));
    }
    if let Some(id) = arg(rest, "show") {
        let id = id.parse().map_err(|_| anyhow!("usage: /tasks show N"))?;
        return Ok(TasksAction::Show(id));
    }
    if let Some(id) = arg(rest, "rm") {
        let id = id.parse().map_err(|_| anyhow!("usage: /tasks rm N"))?;
        return Ok(TasksAction::Remove(id));
    }
    if let Some(id) = arg(rest, "done") {
        let id = id.parse().map_err(|_| anyhow!("usage: /tasks done N"))?;
        return Ok(TasksAction::Done(id));
    }
    if let Some(id) = arg(rest, "cancel") {
        let id = id.parse().map_err(|_| anyhow!("usage: /tasks cancel N"))?;
        return Ok(TasksAction::Cancel(id));
    }
    for (word, start) in [("run", false), ("start", true)] {
        if let Some(options) = arg(rest, word) {
            let usage = format!("usage: /tasks {word} [1-8] [max[=2-8]]");
            let tokens: Vec<&str> = options.split_whitespace().collect();
            let mut next = 0;
            let mut n = None;
            if let Some(first) = tokens.first()
                && let Ok(workers) = first.parse::<usize>()
            {
                n = Some(workers);
                next = 1;
            }
            let mut max = None;
            if let Some(token) = tokens.get(next) {
                max = if *token == "max" {
                    Some(4)
                } else if let Some(attempts) = token.strip_prefix("max=") {
                    let attempts = attempts.parse::<u8>().map_err(|_| anyhow!(usage.clone()))?;
                    if !(2..=8).contains(&attempts) {
                        bail!(usage);
                    }
                    Some(attempts)
                } else {
                    bail!(usage);
                };
                next += 1;
            }
            if tokens.get(next).is_some() {
                bail!(usage);
            }
            let n = n.unwrap_or(2);
            if !(1..=8).contains(&n) {
                bail!(usage);
            }
            return Ok(if start { TasksAction::Start(n, max) } else { TasksAction::Run(n, max) });
        }
    }
    if rest == "stop" {
        return Ok(TasksAction::Stop);
    }
    if rest == "log" {
        return Ok(TasksAction::Log);
    }
    bail!(
        "usage: /tasks, /tasks plan PROMPT, /tasks add TITLE [after N,N], /tasks show N, /tasks run [1-8] [max[=2-8]], /tasks start [1-8] [max[=2-8]], /tasks stop, /tasks log, /tasks done N, /tasks cancel N, or /tasks rm N"
    )
}

fn open_tasks(agent: &Agent) -> Result<crate::tasks::Tasks> {
    let project = agent.ctx.project.as_ref().ok_or_else(|| anyhow!("persistent tasks need a workspace data directory"))?;
    crate::tasks::Tasks::open(&crate::tasks::queue_dir(project))
}

fn task_runner_args(agent: &Agent, parallel: usize, max: Option<u8>) -> Vec<OsString> {
    let mut args = vec![OsString::from("-C"), agent.root().as_os_str().to_os_string()];
    if let Some(model) = agent.provider.model_name() {
        args.extend([OsString::from("--model"), OsString::from(model)]);
    }
    if let Some(script) = agent.provider.script_path() {
        args.extend([OsString::from("--script"), script.as_os_str().to_os_string()]);
    }
    if agent.no_sandbox {
        args.push(OsString::from("--no-sandbox"));
    }
    args.extend([OsString::from("task"), OsString::from("run"), OsString::from("--parallel"), OsString::from(parallel.to_string())]);
    if let Some(attempts) = max {
        args.push(OsString::from("--max"));
        args.push(OsString::from(attempts.to_string()));
    }
    args.extend([OsString::from("--mode"), OsString::from(mode_name(agent.policy.mode))]);
    args.push(OsString::from("--check"));
    if let Some(check) = agent.settings.check.as_deref().filter(|c| !c.trim().is_empty()) {
        args.push(OsString::from(check));
    } else {
        // An empty override is filtered out by the CLI, which explicitly disables any configured
        // project check instead of falling back to it after `/check off`.
        args.push(OsString::new());
    }
    args
}

/// Starts the durable runner detached from this chat, so the user can keep working in this
/// session while independent worker sessions execute the queue. It is still a one-shot process
/// governed by `runner.lock`, not a daemon.
fn start_task_queue(agent: &mut Agent, parallel: usize, max: Option<u8>, io: &mut Io) -> Result<()> {
    let Some(project) = agent.ctx.project.clone() else {
        bail!("persistent tasks need a workspace data directory");
    };
    if !io.ui.confirm(
        "Start persistent tasks?",
        &format!(
            "Eviq will start a background task runner. Ready tasks run in durable worker sessions, up to {parallel} at once in isolated workspace copies. {}merged changes are checked before central tasks close.",
            if let Some(attempts) = max { format!("Each worker uses Eviq Max: {attempts} parallel reviewed attempts, so token use is multiplied. ") } else { "Each worker uses model tokens; ".into() }
        ),
    ) {
        io.ui.note(Tone::Info, "Cancelled.");
        return Ok(());
    }
    {
        let _probe = crate::tasks::FileLock::try_acquire(&project.join("runner.lock"), "running queued tasks")?;
    }
    let log = project.join("runner.log");
    let out = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&log)?;
    let err = out.try_clone()?;
    let exe = std::env::current_exe()?;
    let mut child = std::process::Command::new(exe);
    child.args(task_runner_args(agent, parallel, max)).stdin(std::process::Stdio::null()).stdout(out).stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: the child becomes its own session leader before exec, so closing this terminal
        // cannot signal it as part of the interactive session. Its process group id is its pid.
        unsafe {
            child.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    let mut child = child.spawn()?;
    let pid = child.id();
    // Reap the one-shot runner when it exits; waiting on a side thread keeps the chat responsive
    // while preventing a zombie process for the rest of a long interactive session.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    io.ui.note(Tone::Good, format!("task runner started in background (pid {pid}); `/tasks` shows progress and `/tasks log` shows output"));
    Ok(())
}

/// Runs the durable task runner as its own trusted process, streaming its output through the
/// existing shell view. Worker sessions still apply Eviq's own policy and sandbox; this parent is
/// only the orchestrator, so it is not itself wrapped in the current workspace sandbox.
async fn run_task_queue(agent: &mut Agent, parallel: usize, max: Option<u8>, io: &mut Io) -> Result<()> {
    let Some(project) = agent.ctx.project.clone() else {
        bail!("persistent tasks need a workspace data directory");
    };
    if !io.ui.confirm(
        "Run persistent tasks?",
        &format!(
            "Eviq will run ready tasks in durable worker sessions, up to {parallel} at once in isolated workspace copies. {}merged changes are checked before central tasks close.",
            if let Some(attempts) = max { format!("Each worker uses Eviq Max: {attempts} parallel reviewed attempts, so token use is multiplied. ") } else { "Each worker uses model tokens; ".into() }
        ),
    ) {
        io.ui.note(Tone::Info, "Cancelled.");
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let mut child = tokio::process::Command::new("sh");
    child.arg("-c").arg("exec 2>&1\nexec \"$@\"").arg("eviq-task-runner").arg(exe).args(task_runner_args(agent, parallel, max));
    child.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).kill_on_drop(true);
    let mut child = crate::reaper::spawn_async(&mut child)?;
    let cancel = arm(agent, io);
    let _tracked = crate::reaper::Tracked::new(child.id());
    let shown = format!("eviq task run --parallel {parallel}{}", max.map_or(String::new(), |attempts| format!(" --max {attempts}")));
    io.ui.send(ToUi::Shell(ShellOut::Start { cmd: shown.clone(), private: true }));
    let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(child.stdout.take().expect("piped")));
    let critical = project.join(crate::orchestrate::MERGE_CRITICAL);
    let mut cancel_requested = false;
    let mut waiting_for_critical = false;
    // Keep the critical lock held until the killed runner has been reaped. Otherwise a process
    // waiting to enter merge validation could start that non-atomic section after we release it.
    let mut critical_guard: Option<crate::tasks::FileLock> = None;
    let status = loop {
        let mut finish = false;
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => io.ui.send(ToUi::Shell(ShellOut::Line(l))),
                _ => finish = true,
            },
            () = cancel.fired(), if !cancel_requested => {
                cancel_requested = true;
                match crate::tasks::FileLock::try_acquire(&critical, "interrupting the task runner") {
                    Ok(guard) => {
                        critical_guard = Some(guard);
                        if let Some(id) = child.id() {
                            // SAFETY: signals the process group this runner was started in.
                            crate::reaper::kill(id as i32);
                        }
                        finish = true;
                    }
                    Err(_) => {
                        waiting_for_critical = true;
                        io.ui.note(Tone::Warn, "Merge validation is finishing; interruption is deferred so rejected changes can roll back.");
                    }
                }
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(100)), if waiting_for_critical => {
                let lock_free = crate::tasks::FileLock::try_acquire(&critical, "interrupting the task runner").ok();
                if lock_free.is_some() || matches!(child.try_wait(), Ok(Some(_))) {
                    critical_guard = lock_free;
                    if let Some(id) = child.id() {
                        // SAFETY: signals the process group this runner was started in.
                        crate::reaper::kill(id as i32);
                    }
                    finish = true;
                }
            }
        }
        if finish {
            break child.wait().await;
        }
    };
    drop(critical_guard);
    let code = status.ok().and_then(|s| s.code()).map_or("killed".into(), |c| c.to_string());
    io.ui.send(ToUi::Shell(ShellOut::End(code.clone())));
    io.ui.send(ToUi::Ended { error: None, interrupted: cancel.is_fired() });
    if code == "0" {
        io.ui.note(Tone::Good, "Persistent task runner finished.");
    } else if !cancel.is_fired() {
        io.ui.note(Tone::Warn, format!("Persistent task runner exited {code}."));
    }
    Ok(())
}

/// Plans a durable dependency graph with the current model, then queues exactly the approved graph.
/// Planning output is only a proposal: deterministic validation and the user's confirmation are the
/// trust boundary before any persistent queue mutation.
async fn plan_task_queue(agent: &mut Agent, objective: &str, io: &mut Io) -> Result<()> {
    let existing = open_tasks(agent)?.list.clone();
    io.ui.note(Tone::Info, "Planning persistent tasks…");
    let cancel = arm(agent, io);
    let result = crate::task_plan::propose(agent, objective, &existing).await;
    let interrupted = cancel.is_fired();
    let planned = match result {
        Ok(planned) => planned,
        Err(e) => {
            io.ui.send(ToUi::Ended { error: (!interrupted).then(|| format!("{e:#}")), interrupted });
            return Ok(());
        }
    };
    io.ui.send(ToUi::Ended { error: None, interrupted });
    if interrupted {
        return Ok(());
    }
    io.ui.send(ToUi::Panel { title: "Planned persistent tasks".into(), body: crate::task_plan::render(&planned), mono: true, open: true });
    if !io.ui.confirm(
        "Add planned tasks?",
        &format!(
            "Eviq will add {} durable task{} exactly as shown. Dependencies are inside the new graph, approved shell checks run sandboxed in isolated validation copies, and no worker starts until `/tasks run` or `/tasks start`.",
            planned.len(),
            if planned.len() == 1 { "" } else { "s" }
        ),
    ) {
        io.ui.note(Tone::Info, "Cancelled.");
        return Ok(());
    }
    let ids = open_tasks(agent)?.add_graph(&planned)?;
    io.ui.note(
        Tone::Good,
        format!(
            "planned tasks {} added; inspect with `/tasks` or run them with `/tasks start`",
            ids.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
        ),
    );
    Ok(())
}

async fn tasks(agent: &mut Agent, rest: &str, io: &mut Io) -> Result<()> {
    match parse_tasks(rest)? {
        TasksAction::List => {
            let body = open_tasks(agent)?.render();
            io.ui.send(ToUi::Panel { title: "Persistent tasks".into(), body, mono: true, open: true });
        }
        TasksAction::Plan(objective) => plan_task_queue(agent, objective, io).await?,
        TasksAction::Add(title, deps) => {
            let id = open_tasks(agent)?.add(title, deps)?;
            io.ui.note(Tone::Good, format!("task {id} added"));
        }
        TasksAction::Show(id) => {
            let body = open_tasks(agent)?.detail(id)?;
            io.ui.send(ToUi::Panel { title: format!("Persistent task {id}"), body, mono: true, open: true });
        }
        TasksAction::Remove(id) => {
            open_tasks(agent)?.remove(id)?;
            io.ui.note(Tone::Good, format!("task {id} removed"));
        }
        TasksAction::Done(id) => {
            open_tasks(agent)?.set_status(id, crate::tasks::Status::Done)?;
            io.ui.note(Tone::Good, format!("task {id} done"));
        }
        TasksAction::Cancel(id) => {
            open_tasks(agent)?.set_status(id, crate::tasks::Status::Cancelled)?;
            io.ui.note(Tone::Good, format!("task {id} cancelled"));
        }
        TasksAction::Run(n, max) => run_task_queue(agent, n, max, io).await?,
        TasksAction::Start(n, max) => start_task_queue(agent, n, max, io)?,
        TasksAction::Stop => {
            let project = agent.ctx.project.as_ref().ok_or_else(|| anyhow!("persistent tasks need a workspace data directory"))?;
            let stop = project.join(crate::orchestrate::RUNNER_STOP);
            match crate::tasks::FileLock::try_acquire(&project.join("runner.lock"), "checking the task runner") {
                Ok(_free) => {
                    let _ = std::fs::remove_file(&stop);
                    io.ui.note(Tone::Info, "No persistent task runner is active.");
                }
                Err(_) => {
                    crate::orchestrate::request_runner_stop(project)?;
                    io.ui.note(Tone::Good, "Stop requested; active workers are requeued without merging unproven changes.");
                }
            }
        }
        TasksAction::Log => {
            let project = agent.ctx.project.as_ref().ok_or_else(|| anyhow!("persistent tasks need a workspace data directory"))?;
            let log = project.join("runner.log");
            let body = match std::fs::read(&log) {
                Ok(bytes) => tail_chars(&String::from_utf8_lossy(&bytes), 12_000),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => "no runner log yet".into(),
                Err(e) => return Err(e).context("reading runner log"),
            };
            io.ui.send(ToUi::Panel { title: "Task runner log".into(), body, mono: true, open: true });
        }
    }
    Ok(())
}

fn tail_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().skip(text.chars().count() - max).collect()
}

fn outcome(a: &crate::race::Attempt) -> String {
    let check = if a.checked { "✓ check passed" } else { "· not verified" };
    match &a.error {
        Some(e) => format!("{check} · {}", crate::tools::clip(e, 60)),
        None => format!("{check} · {} files +{} -{}", a.changes.len(), a.added, a.removed),
    }
}

fn parse_team<'a>(rest: &'a str, roles: &[crate::role::Role]) -> Result<(&'a str, &'a str)> {
    if rest.is_empty() {
        bail!("usage: /team [ROLE] PROMPT");
    }
    if let Some(role) = roles.iter().find(|r| r.name == rest) {
        if !role.writes {
            bail!("`{rest}` is read-only; /team runs roles that can change files");
        }
        bail!("usage: /team [ROLE] PROMPT");
    }
    if let Some((first, prompt)) = rest.split_once(char::is_whitespace)
        && let Some(role) = roles.iter().find(|r| r.name == first)
    {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            bail!("usage: /team [ROLE] PROMPT");
        }
        if !role.writes {
            bail!("`{first}` is read-only; /team runs roles that can change files");
        }
        return Ok((first, prompt));
    }
    Ok(("fix", rest))
}

/// Runs one writing role or team directly. Unlike a model-chosen `task` call, this is an explicit
/// mode, so it records its own checkpoint pair instead of depending on a surrounding prompt.
async fn team(agent: &mut Agent, rest: &str, io: &mut Io) -> Result<()> {
    let (role, prompt) = parse_team(rest, &agent.roles)?;
    let Some(role) = agent.roles.iter().find(|r| r.name == role) else {
        bail!(
            "unknown team `{role}`; available writing roles: {}",
            agent.roles.iter().filter(|r| r.writes).map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ")
        );
    };
    if !role.writes {
        bail!("`{}` is read-only; /team runs roles that can change files", role.name);
    }
    if agent.policy.mode == Mode::Plan {
        bail!("/team changes files; switch out of plan mode first");
    }
    let role_name = role.name.clone();
    let kind = if role.steps.is_empty() { "writing subagent" } else { "subagent team" };
    if !io.ui.confirm(
        "Start a subagent team?",
        &format!(
            "The `{role_name}` {kind} works in a private copy, then merges only completed changes.
             Expect several times the tokens of a normal prompt."
        ),
    ) {
        io.ui.note(Tone::Info, "Cancelled.");
        return Ok(());
    }
    io.routed = None;
    let label = format!("/team {role_name} {prompt}");
    agent.begin_direct_change(&label)?;
    let cancel = arm(agent, io);
    io.ui.note(Tone::Info, format!("Running the `{role_name}` {kind} in a private workspace copy…"));
    let out = agent.task(serde_json::json!({"agent": role_name, "description": format!("team {role_name}"), "prompt": prompt})).await;
    let interrupted = cancel.is_fired();
    let body = if interrupted && !out.content.contains("interrupted") {
        format!(
            "Interrupted before the team finished. Unmerged private-copy work was discarded.

{}",
            out.content
        )
    } else {
        out.content
    };
    agent.finish_direct_change(body.clone(), &mut io.ui)?;
    io.ui.send(ToUi::Ended { error: None, interrupted });
    io.ui.send(ToUi::Panel { title: format!("Team `{role_name}` result"), body, mono: false, open: true });
    Ok(())
}

async fn race(agent: &mut Agent, rest: &str, max: bool, io: &mut Io) -> Result<()> {
    let (n, prompt) = match rest.split_once(char::is_whitespace) {
        Some((k, p)) if k.parse::<usize>().is_ok() => (k.parse::<usize>()?, p.trim()),
        _ => (if max { 4 } else { 3 }, rest),
    };
    let name = if max { "max" } else { "race" };
    if prompt.is_empty() || !(2..=8).contains(&n) {
        bail!("usage: /{name} [2-8] PROMPT");
    }
    if max
        && !io.ui.confirm(
            "Start Eviq Max?",
            &format!(
                "Eviq Max runs {n} attempts at once, each with its own subagent team and independent diff review.\n\
                 Expect many times the tokens of a normal prompt; on a paid API that is real money."
            ),
        )
    {
        io.ui.note(Tone::Info, "Cancelled.");
        return Ok(());
    }
    let cancel = arm(agent, io);
    let how = agent.settings.check.as_deref().map_or("no check configured; /check CMD ranks by it".into(), |c| format!("ranked by `{c}`"));
    io.ui.note(Tone::Info, format!("Racing {n} attempts in private copies of the workspace ({how})"));
    let ui = &io.ui;
    let show = |a: &crate::race::Attempt| ui.note(Tone::Info, format!("attempt {} finished: {}", a.n, outcome(a)));
    let attempts = crate::race::run(agent, n, prompt, max, &cancel, &show).await;
    let attempts = match attempts {
        Ok(a) => a,
        Err(e) => {
            let interrupted = cancel.is_fired();
            io.ui.send(ToUi::Ended { error: (!interrupted).then(|| format!("{e:#}")), interrupted });
            return Ok(());
        }
    };
    if let Err(error) = crate::race::record_attempt_usage(agent, &attempts) {
        crate::race::preserve_nonadopted_artifacts(&attempts, None, &agent.session, &mut io.ui);
        io.ui.send(ToUi::Ended { error: Some(format!("{error:#}")), interrupted: false });
        return Ok(());
    }
    let result: Result<Option<usize>> = async {
        let mut options = Vec::new();
        for (i, a) in attempts.iter().enumerate() {
            let mut files = Vec::new();
            for c in &a.changes {
                let (old, new) = a.versions(&c.path)?;
                if is_binary(&old) || is_binary(&new) {
                    continue;
                }
                files.push((c.path.clone(), String::from_utf8_lossy(&old).into_owned(), String::from_utf8_lossy(&new).into_owned()));
            }
            io.ui.send(ToUi::Diffs { title: format!("Attempt {} · {}", i + 1, outcome(a)), files, open: false });
            let first = a.report.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            options.push(format!("{} · {}", outcome(a), crate::tools::clip(first, 80)));
        }
        let picked = io.ui.pick("Adopt which attempt? Open the attempts above to see their diffs.", options);
        match picked.and_then(|i| attempts.get(i)) {
            Some(a) => {
                let adopted = a.n;
                agent.adopt(prompt, a, &mut io.ui)?;
                io.ui.note(Tone::Good, format!("Adopted attempt {} ({} files). /undo reverts it.", a.n, a.changes.len()));
                Ok(Some(adopted))
            }
            None => {
                io.ui.note(Tone::Info, "Discarded all attempts; the workspace is unchanged.");
                Ok(None)
            }
        }
    }
    .await;
    let adopted = result.as_ref().ok().copied().flatten();
    crate::race::preserve_nonadopted_artifacts(&attempts, adopted, &agent.session, &mut io.ui);
    match result {
        Ok(_) => io.ui.send(ToUi::Ended { error: None, interrupted: false }),
        Err(error) => io.ui.send(ToUi::Ended { error: (!cancel.is_fired()).then(|| format!("{error:#}")), interrupted: cancel.is_fired() }),
    }
    Ok(())
}

/// The parts of /chrome that touch the browser itself; logins are managed on screen.
async fn chrome(agent: &mut Agent, what: &str, io: &mut Io) -> Result<()> {
    match what {
        "clear-site-data" => io.ui.note(Tone::Good, crate::browser::clear(false)?),
        "reset" => io.ui.note(Tone::Good, crate::browser::clear(true)?),
        "install" => {
            let cancel = arm(agent, io);
            io.ui.note(Tone::Info, "Downloading Chrome for Testing (about 100 MB)…");
            let r = tokio::select! {
                r = crate::browser::install() => r,
                () = cancel.fired() => Err(anyhow!("cancelled")),
            };
            let interrupted = cancel.is_fired();
            io.ui.send(ToUi::Ended { error: r.as_ref().err().filter(|_| !interrupted).map(|e| format!("{e:#}")), interrupted });
            if let Ok(done) = r {
                io.ui.note(Tone::Good, done);
            }
        }
        _ => io.ui.send(ToUi::Panel { title: "Eviq's browser".into(), body: crate::browser::status(), mono: true, open: true }),
    }
    Ok(())
}

/// Runs a slash command; true means quit.
async fn command(agent: &mut Agent, cmd: &str, io: &mut Io) -> Result<bool> {
    let mut words = cmd.split_whitespace();
    let name = agent.settings.ecosystem.command(words.next().unwrap_or(""));
    let args: Vec<&str> = words.collect();
    let ui = &io.ui;
    match name {
        "exit" | "quit" | "q" => return Ok(true),
        "skills" => {
            let config = crate::config::config_dir().ok_or_else(|| anyhow!("no config directory"))?;
            match args.as_slice() {
                [] => {
                    let entries = crate::skill::library(agent.root(), Some(&config), crate::trust::is_trusted(agent.root()))?;
                    let body = format!(
                        "{}\nUse a skill from another tool with /skills adopt SOURCE NAME. It stays where it is; nothing is copied.",
                        crate::skill::library_text(&entries)
                    );
                    ui.send(ToUi::Panel { title: "Skill library".into(), body, mono: true, open: true });
                }
                ["adopt", source, name] => {
                    let dir = crate::skill::Source::parse(source)?.root().ok_or_else(|| anyhow!("no home directory"))?.join(name);
                    let report = crate::skill::audit(&dir)?;
                    let force = report.risk() != "low";
                    if force && !ui.confirm(&format!("Adopt {name} despite {} risk?", report.risk()), &report.markdown(name)) {
                        ui.note(Tone::Info, "Not adopted.");
                        return Ok(false);
                    }
                    crate::skill::adopt(source, name, &config, force)?;
                    ui.note(Tone::Good, format!("Adopted {name} from {source}. It stays where it is and loads in new sessions."));
                }
                ["reject", source, name] => {
                    crate::skill::reject(source, name, &config)?;
                    ui.note(Tone::Good, format!("Rejected {name} from {source}. New sessions will not load it."));
                }
                _ => bail!("usage: /skills [adopt|reject SOURCE NAME]"),
            }
        }
        "memory" => {
            let m = agent.memory.as_ref().ok_or_else(|| anyhow!("memory is unavailable: no config directory"))?;
            match args.as_slice() {
                [] if m.entries().is_empty() => ui.note(Tone::Info, "Nothing remembered yet."),
                [] => ui.send(ToUi::Panel { title: "Memory".into(), body: m.render(), mono: true, open: true }),
                ["rm", n] => {
                    let (k, note) = m.remove(n.parse().map_err(|_| anyhow!("usage: /memory rm N"))?)?;
                    ui.note(Tone::Good, format!("Forgot [{k}] {note}"));
                }
                _ => bail!("usage: /memory [rm N]"),
            }
        }
        "watch" => {
            let on = match args.as_slice() {
                [] => io.watch.as_ref().map_or(true, |w| !w.on()),
                ["on"] => true,
                ["off"] => false,
                _ => bail!("usage: /watch [on|off]"),
            };
            if on {
                if let Err(why) = crate::watch::require_trust(agent.root()) {
                    io.watch = Err(why);
                    super::WATCHING.store(false, std::sync::atomic::Ordering::SeqCst);
                } else if io.watch.is_err() {
                    io.watch = start_watch(agent.root());
                }
            }
            match &mut io.watch {
                Ok(w) => {
                    w.set(on);
                    super::WATCHING.store(on, std::sync::atomic::Ordering::SeqCst);
                    if on {
                        io.ui.note(
                            Tone::Good,
                            "Watching: save a comment ending in eviq! for a change, or eviq? for a question, in any editor.",
                        );
                    } else {
                        io.ui.note(Tone::Info, "Stopped watching for eviq comments.");
                    }
                }
                Err(why) if on => io.ui.note(Tone::Warn, format!("Cannot watch: {why}")),
                Err(_) => io.ui.note(Tone::Info, "Not watching."),
            }
            io.ui.send(ToUi::Status(super::status(agent)));
        }
        "undo" => {
            let rewind = agent.undo()?;
            ui.note(Tone::Good, "Reverted files and conversation to before the last prompt.");
            if !rewind.requeued_tasks.is_empty() {
                ui.note(
                    Tone::Warn,
                    format!(
                        "Requeued task(s) {} because undo removed their completed changes.",
                        rewind.requeued_tasks.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
            if let Some(p) = rewind.prompt {
                ui.send(ToUi::Prefill(p));
            }
        }
        "rewind" => {
            let Some(n) = args.first() else {
                ui.send(ToUi::Panel { title: "Checkpoints".into(), body: checkpoints(agent), mono: true, open: true });
                return Ok(false);
            };
            let n: usize = n.trim_start_matches('#').parse().map_err(|_| anyhow!("usage: /rewind N [code|chat]"))?;
            let (code, chat) = match args.get(1).copied() {
                None | Some("both") => (true, true),
                Some("code") => (true, false),
                Some("chat") => (false, true),
                Some(other) => bail!("unknown rewind target `{other}`; use code, chat or both"),
            };
            let rewind = agent.rewind(n, code, chat)?;
            let what = match (code, chat) {
                (true, true) => "files and conversation",
                (true, false) => "files",
                _ => "conversation",
            };
            ui.note(Tone::Good, format!("Restored {what} to checkpoint #{n}."));
            if !rewind.requeued_tasks.is_empty() {
                ui.note(
                    Tone::Warn,
                    format!(
                        "Requeued task(s) {} because rewind removed their completed changes.",
                        rewind.requeued_tasks.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
            if let Some(p) = rewind.prompt {
                ui.send(ToUi::Prefill(p));
            }
        }
        "redo" => {
            let requeued = agent.redo()?;
            ui.note(Tone::Good, "Put back what the last rewind removed.");
            if !requeued.is_empty() {
                ui.note(
                    Tone::Warn,
                    format!(
                        "Requeued task(s) {} because redo removed their newer completed changes.",
                        requeued.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
        }
        "fork" => {
            let upto = match args.first() {
                None => agent.session.messages.len(),
                Some(n) => {
                    let n: usize = n.trim_start_matches('#').parse().map_err(|_| anyhow!("usage: /fork [N]"))?;
                    agent.session.checkpoints.iter().find(|c| c.n == n).ok_or_else(|| anyhow!("no checkpoint #{n}"))?.at_msg
                }
            };
            let was = agent.session.id.clone();
            let prompt = agent.session.messages.get(upto).filter(|m| m.is_prompt()).map(crate::message::Message::words);
            let forked = agent.session.fork(agent.root(), upto)?;
            agent.switch_session(forked);
            ui.note(
                Tone::Good,
                format!("Now in session {}; {was} is unchanged (eviq --resume {was}). Files were not touched.", agent.session.id),
            );
            if let Some(p) = prompt {
                ui.send(ToUi::Prefill(p));
            }
        }
        "name" => {
            let name = args.join(" ");
            if name.is_empty() {
                bail!("usage: /name NAME");
            }
            agent.session.record(crate::session::Record::Name { name: name.clone() })?;
            ui.note(Tone::Good, format!("Named this session `{name}`; eviq --resume {name} continues it."));
        }
        "export" => {
            let own = agent.root().join(format!("eviq-{}.md", agent.session.id));
            let path = args.first().map_or_else(|| own.clone(), |p| agent.root().join(p));
            // Only this session's own export is ever replaced; any other file stays as it is.
            if path != own && path.exists() {
                bail!("{} already exists; /export only writes new files", path.display());
            }
            std::fs::write(&path, agent.transcript())?;
            ui.note(Tone::Good, format!("Wrote {}.", path.display()));
        }
        "checkpoints" => ui.send(ToUi::Panel { title: "Checkpoints".into(), body: checkpoints(agent), mono: true, open: true }),
        "diff" => diff(agent, args.first().copied(), ui)?,
        "check" => {
            match args.join(" ").trim() {
                "" => {}
                "off" => {
                    agent.settings.check = None;
                    agent.adopted_check = false;
                    agent.adopted_check_incomplete = false;
                }
                cmd => {
                    agent.settings.check = Some(cmd.to_string());
                    agent.adopted_check = false;
                    agent.adopted_check_incomplete = false;
                }
            }
            ui.note(Tone::Info, format!("check: {}", agent.settings.check.as_deref().unwrap_or("off")));
        }
        "mode" => {
            if let Some(m) = args.first() {
                agent.policy.mode = match *m {
                    "plan" => Mode::Plan,
                    "ask" => Mode::Ask,
                    "guarded" => Mode::Guarded,
                    "go" => Mode::Go,
                    "auto" => Mode::Auto,
                    "full" => Mode::Full,
                    // Cycling never lands on full access; that takes an explicit `/mode full`.
                    "next" => match agent.policy.mode {
                        Mode::Plan => Mode::Ask,
                        Mode::Ask => Mode::Guarded,
                        Mode::Guarded => Mode::Go,
                        Mode::Go => Mode::Auto,
                        Mode::Auto | Mode::Full => Mode::Plan,
                    },
                    other => bail!("unknown mode `{other}`; use plan, ask, guarded, go, auto or full"),
                };
                crate::sandbox::full_access(agent.policy.mode == Mode::Full);
                if agent.policy.mode == Mode::Full {
                    ui.note(Tone::Warn, "Full access: no approvals and no sandbox. Every change is still rewindable.");
                }
            }
            ui.note(
                Tone::Info,
                format!(
                    "mode: {}",
                    agent.settings.ecosystem.approval_label(agent.policy.mode).unwrap_or_else(|| mode_name(agent.policy.mode))
                ),
            );
        }
        "model" => {
            let m = args.first().ok_or_else(|| anyhow!("usage: /model NAME"))?;
            std::sync::Arc::get_mut(&mut agent.provider).ok_or_else(|| anyhow!("the model is busy; try again in a moment"))?.set_model(m);
            let capability = if agent.provider.is_local() { agent.provider.probe().await } else { None };
            let fingerprint = crate::adaptive::Fingerprint::detect(&agent.provider, capability.as_ref());
            let runtime =
                crate::adaptive::RuntimeProfile::build(&fingerprint, agent.provider.default_max_tokens(), agent.settings.forced_small);
            agent.settings.max_tokens =
                agent.settings.configured_max_tokens.unwrap_or(runtime.max_tokens).min(fingerprint.max_output.unwrap_or(u32::MAX));
            agent.settings.temperature = agent.settings.configured_temperature.or(runtime.temperature);
            agent.settings.context = agent
                .settings
                .configured_context
                .unwrap_or(runtime.context)
                .min(capability.as_ref().and_then(|c| c.context).unwrap_or(usize::MAX));
            agent.settings.max_steps = agent.settings.configured_max_steps.unwrap_or(runtime.max_steps);
            agent.settings.small_model = runtime.small_model;
            agent.settings.interface = runtime.interface;
            agent.settings.system = prompt::system(
                &agent.ctx.root,
                crate::config::config_dir().as_deref(),
                agent.settings.system_custom.as_deref(),
                agent.settings.system_replace,
                runtime.interface,
                agent.settings.ecosystem,
            ) + &agent.settings.system_extra.clone();
            agent.ctx.small = runtime.small_model;
            ui.note(Tone::Info, format!("model: {} ({})", agent.provider.label(), runtime.describe(&fingerprint)));
        }
        "think" => {
            if let Some(level) = args.first() {
                let e = crate::provider::Effort::parse(level).ok_or_else(|| anyhow!("use low, medium, high, xhigh or max"))?;
                crate::provider::set_effort(e);
            }
            let now = agent.provider.effort_level().map_or("the model's default", |e| e.name());
            ui.note(Tone::Info, format!("thinking: {now}"));
        }
        "plan" => {
            let plan = render_plan(&agent.session.plan);
            if plan.is_empty() {
                ui.note(Tone::Info, "No plan yet.");
            } else {
                ui.send(ToUi::Panel { title: "Plan".into(), body: plan, mono: true, open: true });
            }
        }
        "focus" => {
            let mut focus: BTreeSet<String> = agent.session.focus.clone();
            for a in &args {
                match (a.strip_prefix('+'), a.strip_prefix('-')) {
                    (Some(p), _) => {
                        if !agent.root().join(p).is_file() {
                            bail!("{p} is not a file");
                        }
                        focus.insert(p.to_string());
                    }
                    (_, Some(p)) => {
                        focus.remove(p);
                    }
                    _ => bail!("usage: /focus +path -path"),
                }
            }
            if !args.is_empty() {
                agent.reset_focus(focus)?;
            }
            let list: Vec<&str> = agent.session.focus.iter().map(String::as_str).collect();
            ui.note(Tone::Info, format!("focus: {}", if list.is_empty() { "(empty)".into() } else { list.join(", ") }));
        }
        "context" => {
            let s = &agent.session;
            let tokens = crate::context::size(&crate::context::project(s));
            ui.note(
                Tone::Info,
                format!(
                    "history ≈ {tokens} tokens of {} · {} messages · folded below #{} · condensed below #{}",
                    agent.settings.context,
                    s.messages.len(),
                    s.fold,
                    s.drop
                ),
            );
        }
        "compact" => {
            let compacted = crate::context::compact_history(&mut agent.session)?;
            ui.note(
                Tone::Info,
                if compacted { "Older messages folded; the transcript is unchanged." } else { "No older messages to fold." },
            );
        }
        "resume" if agent.settings.ecosystem == crate::ecosystem::Ecosystem::ClaudeCode => {
            let dir = agent.session.dir.as_ref().ok_or_else(|| anyhow!("this session is not persisted"))?;
            let live = crate::session::live_ids(dir);
            let path = crate::session::list(dir)
                .into_iter()
                .find(|path| {
                    path.file_stem()
                        .and_then(|id| id.to_str())
                        .is_some_and(|id| !live.iter().any(|other| other == id) && args.first().is_none_or(|requested| id == *requested))
                })
                .ok_or_else(|| anyhow!("no matching closed session in this workspace"))?;
            agent.switch_session(crate::session::Session::open(&path)?);
            ui.send(ToUi::Replay(super::replay(agent)));
        }
        "usage" => ui.note(Tone::Info, crate::ui::session_usage_line(&agent.session)),
        "computer" => {
            let on = match args.first().copied() {
                None => agent.tools.get("computer").is_none(),
                Some("on") => true,
                Some("off") => false,
                Some(_) => bail!("usage: /computer [on|off]"),
            };
            if on {
                let ready = crate::tools::computer::readiness();
                if !cfg!(target_os = "linux") {
                    bail!("{ready}");
                }
                if agent.tools.get("computer").is_none() {
                    agent.tools.add(crate::tools::computer::Computer::new());
                }
                ui.note(
                    Tone::Warn,
                    format!("Isolated desktop is on. Only configured apps can be opened, and each call requires approval. {ready}"),
                );
            } else {
                agent.tools.remove("computer");
                ui.note(Tone::Info, "Desktop control is off.");
            }
        }
        "new" | "clear" => {
            let dir = agent.session.dir.clone().ok_or_else(|| anyhow!("this session is not persisted"))?;
            let fresh = crate::session::Session::create(&dir, agent.root())?;
            agent.switch_session(fresh);
            ui.note(Tone::Good, format!("Started session {}.", agent.session.id));
        }
        other => bail!("unknown command /{other}; /help lists them"),
    }
    Ok(false)
}

/// Offers to continue a session whose process stopped without closing it.
pub fn recover(agent: &mut Agent, log: &std::path::Path, io: &mut Io) {
    let old = match crate::session::Session::open(log) {
        Ok(s) if !s.messages.is_empty() => s,
        _ => {
            crate::session::settle(log);
            return;
        }
    };
    let when = timestamp(old.created);
    let pending: Vec<String> = match old.messages.last() {
        Some(m) if m.role == crate::message::Role::Assistant => {
            m.tool_uses().map(|(_, name, input)| agent.tools.get(name).map_or_else(|| name.to_string(), |t| t.title(input))).collect()
        }
        _ => Vec::new(),
    };
    let mut body = format!(
        "Eviq stopped without closing the session from {} (a crash, a power cut or a closed terminal):\n{}",
        &when[..16],
        old.resume_card()
    );
    if !pending.is_empty() {
        body.push_str(&format!(
            "\nIt was in the middle of: {}. That may have run partly; Eviq checks its effects before repeating it.",
            pending.join(", ")
        ));
    }
    body.push_str("\nResuming brings back the conversation, plan and notes. Files are as they are on disk; /diff shows what changed.");
    if !io.ui.confirm("Resume the interrupted session?", &body) {
        crate::session::settle(log);
        io.ui.note(Tone::Info, format!("Started fresh. eviq --resume {} still opens the interrupted session.", old.id));
        return;
    }
    let fresh = agent.session.path().filter(|_| agent.session.messages.is_empty());
    agent.switch_session(old);
    if let Some(p) = fresh {
        let _ = std::fs::remove_file(p);
    }
    io.ui.send(ToUi::Replay(super::replay(agent)));
    io.ui.note(Tone::Good, "Resumed where Eviq stopped.");
}

fn checkpoints(agent: &Agent) -> String {
    let cps = &agent.session.checkpoints;
    if cps.is_empty() {
        return "No checkpoints yet.".into();
    }
    let mut out = String::new();
    for c in cps.iter().rev().take(30).rev() {
        let kind = if c.prompt { "prompt" } else { "step  " };
        out.push_str(&format!("#{:<4} {}  {kind}  {}\n", c.n, &timestamp(c.time)[11..], c.label));
    }
    out.push_str("\n/rewind N restores files and conversation; add `code` or `chat` for one side.");
    out
}

fn diff(agent: &Agent, n: Option<&str>, ui: &Bridge) -> Result<()> {
    let store = agent.store.as_ref().ok_or_else(|| anyhow!("no workspace store"))?;
    let cp = match n {
        Some(n) => {
            let n: usize = n.trim_start_matches('#').parse()?;
            agent.session.checkpoints.iter().find(|c| c.n == n)
        }
        None => agent.session.checkpoints.iter().rev().find(|c| c.prompt),
    }
    .ok_or_else(|| anyhow!("no such checkpoint"))?;
    let old = store.manifest(cp.snap)?;
    let (_, now) = store.snapshot()?;
    let changes = snapshot::changes(&old, &now);
    if changes.is_empty() {
        ui.note(Tone::Info, format!("No changes since checkpoint #{}.", cp.n));
        return Ok(());
    }
    let bytes = |m: &snapshot::Manifest, p: &str| m.get(p).and_then(|e| store.get(e.hash).ok()).unwrap_or_default();
    let mut files = Vec::new();
    let mut binary = Vec::new();
    for c in &changes {
        let before = if c.kind == ChangeKind::Added { Vec::new() } else { bytes(&old, &c.path) };
        let after = if c.kind == ChangeKind::Deleted { Vec::new() } else { bytes(&now, &c.path) };
        if is_binary(&before) || is_binary(&after) {
            binary.push(format!("{} (binary, {} → {} bytes)", c.path, before.len(), after.len()));
            continue;
        }
        files.push((c.path.clone(), String::from_utf8_lossy(&before).into_owned(), String::from_utf8_lossy(&after).into_owned()));
    }
    let s = if changes.len() == 1 { "" } else { "s" };
    ui.send(ToUi::Diffs { title: format!("Changes since checkpoint #{} · {} file{s}", cp.n, changes.len()), files, open: true });
    if !binary.is_empty() {
        ui.note(Tone::Info, binary.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_start_rejects_an_untrusted_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let reason = start_watch(dir.path()).err().expect("watch must not start");
        assert!(reason.contains("eviq trust add"));
    }

    #[tokio::test]
    async fn team_command_merges_reviewed_work_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let turns = vec![
            vec![crate::message::Block::Text { text: "Explored: create team.txt.".into() }],
            vec![crate::message::Block::ToolUse {
                id: "1".into(),
                name: "write".into(),
                input: serde_json::json!({"path": "team.txt", "content": "done\n"}),
            }],
            vec![crate::message::Block::Text { text: "Implemented team.txt.".into() }],
            vec![crate::message::Block::Text { text: "Verification passed.".into() }],
            vec![crate::message::Block::Text { text: "Tests passed.".into() }],
            vec![crate::message::Block::Text { text: "The change is correct.\nVERDICT: approve".into() }],
        ];
        let mut agent = crate::agent::tests::agent(dir.path(), turns);
        let (tx, rx) = std::sync::mpsc::channel();
        let panels = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = panels.clone();
        let consumer = std::thread::spawn(move || {
            while let Ok(message) = rx.recv() {
                match message {
                    super::ToUi::Ask(crate::tui::Ask::Confirm { reply, .. }) => {
                        let _ = reply.send(true);
                    }
                    super::ToUi::Panel { body, .. } => seen.lock().unwrap().push(body),
                    _ => {}
                }
            }
        });
        let mut io = Io {
            ui: Bridge { tx, steer: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) },
            ran: Vec::new(),
            routed: Some((0, "scout question".into())),
            templates: Vec::new(),
            watch: Err("off".into()),
        };
        team(&mut agent, "create the team smoke file", &mut io).await.unwrap();
        assert!(io.routed.is_none(), "a recorded team turn supersedes the scout retry state");
        assert!(agent.session.messages.iter().any(|m| m.words() == "/team fix create the team smoke file"));
        drop(io);
        consumer.join().unwrap();
        let panels = panels.lock().unwrap();
        if !agent.root().join("team.txt").exists() {
            panic!("missing team.txt: {panels:?}");
        }
        assert_eq!(std::fs::read_to_string(agent.root().join("team.txt")).unwrap(), "done\n");
        assert!(panels.iter().any(|body| body.contains("Merged into the workspace")), "{panels:?}");
        drop(panels);
        agent.undo().unwrap();
        assert!(!agent.root().join("team.txt").exists());
    }

    #[tokio::test]
    async fn team_command_refuses_plan_mode_before_starting() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::agent::tests::agent(dir.path(), vec![]);
        agent.policy = crate::policy::Policy::new(Mode::Plan, []);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut io = Io {
            ui: Bridge { tx, steer: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) },
            ran: Vec::new(),
            routed: None,
            templates: Vec::new(),
            watch: Err("off".into()),
        };
        let err = team(&mut agent, "create a file", &mut io).await.unwrap_err();
        assert!(err.to_string().contains("switch out of plan mode"), "{err:#}");
        assert!(agent.session.messages.is_empty());
    }

    #[tokio::test]
    async fn tasks_plan_queues_the_approved_graph_with_briefs() {
        let dir = tempfile::tempdir().unwrap();
        let output = r#"{"tasks":[
          {"title":"inspect api","brief":"Inspect the API boundaries and report exact ownership.","verification":"the report names the API boundary files","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]},
          {"title":"implement client","brief":"Implement the client using the API report.","verification":"the relevant client tests pass","writes":["src/client.rs"],"checks":{"files":[],"shell":"cargo test client"},"depends_on":[1]}
        ]}"#;
        let mut agent = crate::agent::tests::agent(dir.path(), vec![vec![crate::message::Block::Text { text: output.into() }]]);
        agent.ctx.project = Some(dir.path().join("data"));
        std::fs::write(agent.root().join("EVIQ.md"), "Workspace rule: keep API ownership explicit.").unwrap();
        agent.settings.system_custom = Some("Configured rule: keep worker briefs deterministic.".into());
        let stale = crate::cancel::Cancel::default();
        stale.fire();
        agent.use_cancel(stale);
        let (tx, rx) = std::sync::mpsc::channel();
        let panels = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = panels.clone();
        let consumer = std::thread::spawn(move || {
            while let Ok(message) = rx.recv() {
                match message {
                    super::ToUi::Ask(crate::tui::Ask::Confirm { reply, .. }) => {
                        let _ = reply.send(true);
                    }
                    super::ToUi::Panel { body, .. } => seen.lock().unwrap().push(body),
                    _ => {}
                }
            }
        });
        let mut io = Io {
            ui: Bridge { tx, steer: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) },
            ran: Vec::new(),
            routed: None,
            templates: Vec::new(),
            watch: Err("off".into()),
        };
        plan_task_queue(&mut agent, "rebuild the client", &mut io).await.unwrap();
        let seen = crate::agent::tests::script(&agent).seen.lock().unwrap();
        let planner_prompt = seen[0].messages[0].text();
        assert!(planner_prompt.contains("Output shape exactly"), "{planner_prompt}");
        assert!(planner_prompt.contains("self-contained"), "{planner_prompt}");
        assert!(planner_prompt.contains("Workspace rule: keep API ownership explicit."), "{planner_prompt}");
        assert!(planner_prompt.contains("Configured rule: keep worker briefs deterministic."), "{planner_prompt}");
        assert!(!agent.ctx.cancel.is_fired(), "planning arms a fresh cancellation token");
        drop(seen);
        drop(io);
        consumer.join().unwrap();
        let body = panels.lock().unwrap().join(
            "
",
        );
        assert!(body.contains("1. inspect api"), "{body}");
        assert!(body.contains("2. implement client after 1"), "{body}");
        assert!(body.contains("writes: src/client.rs"), "{body}");
        assert!(body.contains("check: shell `cargo test client`"), "{body}");
        let tasks = crate::tasks::Tasks::open(&dir.path().join("data")).unwrap();
        assert_eq!(tasks.list.len(), 2);
        assert_eq!(tasks.list[0].status, crate::tasks::Status::Queued);
        assert_eq!(tasks.list[1].status, crate::tasks::Status::Blocked);
        assert_eq!(tasks.list[1].blocked_by, vec![tasks.list[0].id]);
        assert!(tasks.list[1].brief.contains("Verification: the relevant client tests pass"));
        assert_eq!(tasks.list[1].writes.as_deref(), Some(&["src/client.rs".to_string()][..]));
        assert_eq!(tasks.list[1].checks.as_ref().map(|c| c.shell.as_str()), Some("cargo test client"));
        assert!(tasks.detail(tasks.list[1].id).unwrap().contains("Implement the client"));
    }

    #[tokio::test]
    async fn tasks_plan_does_not_mutate_the_queue_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let output = r#"{"tasks":[{"title":"inspect api","brief":"Inspect the API.","verification":"the inspected files are named","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]}]}"#;
        let mut agent = crate::agent::tests::agent(dir.path(), vec![vec![crate::message::Block::Text { text: output.into() }]]);
        agent.ctx.project = Some(dir.path().join("data"));
        let (tx, rx) = std::sync::mpsc::channel();
        let consumer = std::thread::spawn(move || {
            while let Ok(message) = rx.recv() {
                if let super::ToUi::Ask(crate::tui::Ask::Confirm { reply, .. }) = message {
                    let _ = reply.send(false);
                }
            }
        });
        let mut io = Io {
            ui: Bridge { tx, steer: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())) },
            ran: Vec::new(),
            routed: None,
            templates: Vec::new(),
            watch: Err("off".into()),
        };
        plan_task_queue(&mut agent, "rebuild the client", &mut io).await.unwrap();
        drop(io);
        consumer.join().unwrap();
        assert!(crate::tasks::Tasks::open(&dir.path().join("data")).unwrap().list.is_empty());
    }

    #[test]
    fn commands_are_unique_and_parse_their_arguments() {
        let mut names: Vec<&str> = COMMANDS.iter().map(|c| c.0).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
        assert_eq!(arg("/btw what is this", "/btw"), Some("what is this"));
        assert_eq!(arg("/btw", "/btw"), Some(""));
        assert_eq!(arg("/btwx", "/btw"), None);
        assert!(matches!(parse_tasks(""), Ok(TasksAction::List)));
        assert!(matches!(parse_tasks("plan rebuild the API",), Ok(TasksAction::Plan("rebuild the API"))));
        assert!(matches!(parse_tasks("show 2"), Ok(TasksAction::Show(2))));
        assert!(matches!(parse_tasks("add fix the cache"), Ok(TasksAction::Add("fix the cache", ref deps)) if deps.is_empty()));
        assert!(
            matches!(parse_tasks("add fix the cache after 1,2"), Ok(TasksAction::Add("fix the cache", ref deps)) if deps == &vec![1, 2])
        );
        assert!(matches!(parse_tasks("rm 3"), Ok(TasksAction::Remove(3))));
        assert!(matches!(parse_tasks("run"), Ok(TasksAction::Run(2, None))));
        assert!(matches!(parse_tasks("start"), Ok(TasksAction::Start(2, None))));
        assert!(matches!(parse_tasks("start 4"), Ok(TasksAction::Start(4, None))));
        assert!(matches!(parse_tasks("log"), Ok(TasksAction::Log)));
        assert!(matches!(parse_tasks("stop"), Ok(TasksAction::Stop)));
        assert!(matches!(parse_tasks("done 3"), Ok(TasksAction::Done(3))));
        assert!(matches!(parse_tasks("cancel 3"), Ok(TasksAction::Cancel(3))));
        assert!(matches!(parse_tasks("run 4"), Ok(TasksAction::Run(4, None))));
        assert!(matches!(parse_tasks("run max"), Ok(TasksAction::Run(2, Some(4)))));
        assert!(parse_tasks("run max 4").is_err(), "a number after max would be ambiguous: workers or attempts");
        assert!(matches!(parse_tasks("start 4 max"), Ok(TasksAction::Start(4, Some(4)))));
        assert!(parse_tasks("run 9").is_err());
        assert!(parse_tasks("start 9").is_err());
        assert!(parse_tasks("run max max").is_err());
        assert!(matches!(parse_tasks("run 2 max=6"), Ok(TasksAction::Run(2, Some(6)))));
        assert!(parse_tasks("run max=1").is_err());
        assert!(parse_tasks("run max=9").is_err());
        assert!(parse_tasks("run 2 3").is_err());
        let roles = crate::role::builtin();
        assert_eq!(parse_team("repair the cache", &roles).unwrap(), ("fix", "repair the cache"));
        assert_eq!(parse_team("docs write the guide", &roles).unwrap(), ("docs", "write the guide"));
        assert_eq!(parse_team("implement add the flag", &roles).unwrap(), ("implement", "add the flag"));
        assert!(parse_team("review check this", &roles).is_err());
        assert!(parse_team("fix", &roles).is_err());
        assert!(parse_team("review", &roles).is_err());
        assert!(parse_team("", &roles).is_err());
    }

    #[test]
    fn task_runner_args_reach_the_worker_command() {
        let dir = tempfile::tempdir().unwrap();
        let agent = crate::agent::tests::agent(dir.path(), vec![]);
        let args = task_runner_args(&agent, 2, Some(4));
        let at = args.iter().position(|arg| arg == "--max");
        assert_eq!(at.and_then(|i| args.get(i + 1)).map(|arg| arg.as_os_str()), Some(std::ffi::OsStr::new("4")), "{args:?}");
        let args = task_runner_args(&agent, 2, None);
        assert!(!args.iter().any(|arg| arg == "--max"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "--no-sandbox"), "{args:?}");
        let mut agent = crate::agent::tests::agent(dir.path(), vec![]);
        agent.no_sandbox = true;
        let args = task_runner_args(&agent, 2, None);
        assert!(args.iter().any(|arg| arg == "--no-sandbox"), "{args:?}");
    }
}
