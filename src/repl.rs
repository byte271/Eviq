//! Interactive loop and slash commands.

use std::collections::BTreeSet;

use anyhow::{Result, anyhow, bail};
use rustyline::error::ReadlineError;
use rustyline::history::DefaultHistory;
use rustyline::{CompletionType, Config, Editor};

use crate::agent::{Agent, list_changes};
use crate::policy::Mode;
use crate::session::timestamp;
use crate::snapshot::{self, ChangeKind};
use crate::tools::{is_binary, render_plan};
use crate::ui::{Term, dim, paint, usage_line};

pub const HELP: &str = "\
/undo                 revert the last prompt: files and conversation
/redo                 put back what the last /undo or /rewind removed
/rewind [N] [code|chat]  list checkpoints, or restore checkpoint N (both by default)
/diff [N]             changes since checkpoint N (default: start of the last prompt)
/check [CMD|off]      show, set, or clear the command run after every change
/race [N] PROMPT      run N attempts in private workspace copies, then adopt the best
/max [N] PROMPT       Eviq Max: N parallel attempts (default 4), each a full subagent team; heavy token use
/mode [plan|ask|guarded|auto|full]  show or set the permission mode
/model NAME           switch model
/plan                 show the current plan
/focus [+path] [-path]  show or edit the focus set
/context              show context usage and fold state
/memory [rm N]        show what Eviq remembers about you, or forget entry N
/usage                token usage for this session
/fork [N]             continue in a new session branched at checkpoint N (default: now); this one is kept
/name NAME            name this session; `eviq --resume NAME` picks it up
/btw QUESTION         ask a side question; neither it nor the answer joins the conversation
/copy                 copy the last reply to the clipboard
/export [FILE]        write the conversation as Markdown (default: eviq-SESSION.md)
/new                  start a fresh conversation (the time machine keeps history)
/exit                 quit
!CMD runs a shell command and shows its output to the model with your next prompt; !!CMD keeps it private.
@path mentions a file (Tab completes). End a line with \\ to continue on the next line. Ctrl-C interrupts.
While Eviq works, type a line and press Enter to steer it: the model sees it at its next step.";

pub async fn run(mut agent: Agent, first: Option<String>) -> Result<()> {
    let mut term = Term::new();
    let mut rl: Line = Editor::with_config(Config::builder().completion_type(CompletionType::List).build())?;
    rl.set_helper(Some(crate::completion::Slash::new(HELP)));
    let history = crate::config::data_dir()?.join("history.txt");
    let _ = rl.load_history(&history);
    let head = format!(
        "{} {} {} · {} · {}",
        paint("1", "Eviq"),
        dim("by Eusophic"),
        dim(env!("CARGO_PKG_VERSION")),
        agent.provider.label(),
        mode_name(agent.policy.mode)
    );
    let sub = dim(&format!(
        "{} · /help for commands · only model requests and network calls you approve leave this machine",
        agent.root().display()
    ));
    if crate::ui::color() {
        for (i, row) in crate::mascot::still().iter().enumerate() {
            println!("{}  {}", row.trim_end(), [String::new(), head.clone(), sub.clone(), String::new()][i]);
        }
    } else {
        println!("{head}\n{sub}");
    }
    if !agent.session.messages.is_empty() {
        println!("{}", dim(&format!("resumed session {} ({} messages)", agent.session.id, agent.session.messages.len())));
    }
    let mut pending = first;
    let mut prefill = String::new();
    // Output of `!` commands, shown to the model with the next prompt.
    let mut ran: Vec<String> = Vec::new();
    loop {
        if let Some(h) = rl.helper_mut() {
            h.files = crate::snapshot::walk(agent.root(), agent.root()).unwrap_or_default();
        }
        let line = match pending.take() {
            Some(p) => p,
            None => match read(&mut rl, &std::mem::take(&mut prefill)) {
                Ok(Some(l)) => l,
                Ok(None) => break,
                Err(e) => return Err(e),
            },
        };
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let _ = rl.add_history_entry(&line);
        if let Some(cmd) = line.strip_prefix('!') {
            let (private, cmd) = cmd.strip_prefix('!').map_or((false, cmd), |c| (true, c));
            match shell(agent.root(), cmd.trim()).await {
                Ok(note) if !private => ran.push(note),
                Ok(_) => {}
                Err(e) => println!("{}", paint("31", &format!("{e:#}"))),
            }
            continue;
        }
        if let Some(q) = line.strip_prefix("/btw").filter(|q| q.is_empty() || q.starts_with(char::is_whitespace)) {
            if q.trim().is_empty() {
                println!("{}", paint("31", "usage: /btw QUESTION"));
                continue;
            }
            println!();
            agent.arm();
            let result = agent.aside(q.trim(), &mut term).await;
            term.settle();
            if let Err(e) = result {
                println!("{}", paint("33", &format!("  {e:#}")));
            }
            println!();
            continue;
        }
        let raced = line.strip_prefix("/race").map(|r| (r, false)).or_else(|| line.strip_prefix("/max").map(|r| (r, true)));
        if let Some((rest, max)) = raced.filter(|(r, _)| r.is_empty() || r.starts_with(char::is_whitespace)) {
            if let Err(e) = race(&mut agent, &mut term, &mut rl, rest, max).await {
                println!("{}", paint("31", &format!("{e:#}")));
            }
            println!();
            continue;
        }
        if let Some(cmd) = line.strip_prefix('/') {
            match command(&mut agent, cmd) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Prefill(p)) => prefill = p,
                Ok(Flow::Exit) => break,
                Err(e) => println!("{}", paint("31", &format!("{e:#}"))),
            }
            continue;
        }
        let cancel = agent.arm();
        term.cancel = Some(cancel.clone());
        term.turn_usage = Default::default();
        let watch = tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.fire();
            }
        });
        println!();
        crate::ui::busy(true);
        let line = std::iter::once(line).chain(ran.drain(..)).collect::<Vec<_>>().join("\n\n");
        let result = agent.prompt(&line, &mut term).await;
        crate::ui::busy(false);
        watch.abort();
        term.settle();
        if !term.steered.is_empty() {
            prefill = std::mem::take(&mut term.steered).join(" ");
        }
        match result {
            Ok(()) if term.turn_usage.output > 0 => println!("{}", dim(&format!("  {}", usage_line(&term.turn_usage)))),
            Ok(()) => {}
            Err(e) => println!("{}", paint("33", &format!("  {e:#}"))),
        }
        println!();
    }
    let _ = std::fs::create_dir_all(history.parent().unwrap());
    let _ = rl.save_history(&history);
    Ok(())
}

/// Runs a command the user typed after `!` in the workspace, streaming its output, and returns
/// the note that shows it to the model. Ctrl-C stops the command, not Eviq.
async fn shell(root: &std::path::Path, cmd: &str) -> Result<String> {
    use tokio::io::AsyncBufReadExt;
    if cmd.is_empty() {
        bail!("usage: !COMMAND");
    }
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(format!("exec 2>&1\n{cmd}"))
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = tokio::io::BufReader::new(child.stdout.take().expect("piped")).lines();
    let mut out = String::new();
    let status = loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(l) => {
                    println!("{l}");
                    out.push_str(&l);
                    out.push('\n');
                }
                None => break child.wait().await?,
            },
            _ = tokio::signal::ctrl_c() => {
                child.kill().await?;
                out.push_str("(interrupted)\n");
                break child.wait().await?;
            }
        }
    };
    let code = status.code().map_or("killed".into(), |c| c.to_string());
    if !status.success() {
        println!("{}", dim(&format!("exit {code}")));
    }
    let out = crate::redact::redact(&crate::tools::clip(&out, 12_000));
    Ok(format!("[Eviq] The user ran `{cmd}` in the workspace (exit {code}):\n```\n{}\n```", out.trim_end()))
}

/// Puts `text` on the clipboard through the terminal (OSC 52), so it also works over SSH.
fn copy(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let data = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "\x1b]52;c;{data}\x07");
    let _ = out.flush();
}

fn read(rl: &mut Line, prefill: &str) -> Result<Option<String>> {
    let mut text = String::new();
    let mut prompt = paint("1", "› ");
    let mut initial = prefill.to_string();
    loop {
        match rl.readline_with_initial(&prompt, (&initial, "")) {
            Ok(line) => {
                initial.clear();
                if let Some(head) = line.strip_suffix('\\') {
                    text.push_str(head);
                    text.push('\n');
                    prompt = dim("… ");
                    continue;
                }
                text.push_str(&line);
                return Ok(Some(text));
            }
            Err(ReadlineError::Interrupted) => {
                text.clear();
                prompt = paint("1", "› ");
            }
            Err(ReadlineError::Eof) => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
}

type Line = Editor<crate::completion::Slash, DefaultHistory>;

enum Flow {
    Continue,
    Prefill(String),
    Exit,
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Plan => "plan",
        Mode::Ask => "ask",
        Mode::Guarded => "guarded",
        Mode::Auto => "auto",
        Mode::Full => "full",
    }
}

async fn race(agent: &mut Agent, term: &mut Term, rl: &mut Line, rest: &str, max: bool) -> Result<()> {
    let rest = rest.trim();
    let (n, prompt) = match rest.split_once(char::is_whitespace) {
        Some((k, p)) if k.parse::<usize>().is_ok() => (k.parse::<usize>()?, p.trim()),
        _ => (if max { 4 } else { 3 }, rest),
    };
    let name = if max { "max" } else { "race" };
    if prompt.is_empty() || !(2..=8).contains(&n) {
        bail!("usage: /{name} [2-8] PROMPT");
    }
    if max {
        println!(
            "{}",
            paint(
                "33",
                &format!(
                    "Eviq Max runs {n} attempts at once, each with its own subagent team that starts without asking.\n\
                     Expect many times the tokens of a normal prompt; on a paid API that is real money."
                )
            )
        );
        if !rl.readline("Start? [y/N] ")?.trim().eq_ignore_ascii_case("y") {
            println!("{}", dim("Cancelled."));
            return Ok(());
        }
    }
    let cancel = agent.arm();
    let fire = cancel.clone();
    let watch = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            fire.fire();
        }
    });
    let how = agent
        .settings
        .check
        .as_deref()
        .map_or("no check configured; set one with /check to rank by it".into(), |c| format!("ranked by `{c}`"));
    println!("{}", dim(&format!("Racing {n} attempts in private copies of the workspace ({how})…")));
    let show = |a: &crate::race::Attempt| println!("{}", dim(&format!("  attempt {} finished: {}", a.n, outcome(a))));
    let attempts = crate::race::run(agent, n, prompt, max, &cancel, &show).await;
    watch.abort();
    let attempts = attempts?;
    println!();
    for (i, a) in attempts.iter().enumerate() {
        let first = a.report.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        println!("{} {}  {}", paint("1", &format!("[{}]", i + 1)), outcome(a), dim(&crate::tools::clip(first, 100)));
    }
    loop {
        let answer = rl.readline(&format!("Adopt which attempt? [1-{n}, d1 = diff, Enter = none] "))?;
        let answer = answer.trim();
        if answer.is_empty() {
            println!("{}", dim("Discarded all attempts; the workspace is unchanged."));
            return Ok(());
        }
        let (show_diff, k) = match answer.strip_prefix('d') {
            Some(k) => (true, k),
            None => (false, answer),
        };
        let Some(a) = k.parse::<usize>().ok().and_then(|k| attempts.get(k.wrapping_sub(1))) else { continue };
        if show_diff {
            for c in &a.changes {
                let (old, new) = a.versions(&c.path)?;
                if is_binary(&old) || is_binary(&new) {
                    println!("{} {}", paint("1", &c.path), dim(&format!("binary · {} → {} bytes", old.len(), new.len())));
                    continue;
                }
                let (old, new) = (String::from_utf8_lossy(&old), String::from_utf8_lossy(&new));
                println!("{}\n{}", paint("1", &c.path), crate::ui::diff(&c.path, &old, &new, 400));
            }
            println!("{}", a.report);
            continue;
        }
        agent.adopt(prompt, a, term)?;
        term.settle();
        println!("{}", paint("32", &format!("Adopted attempt {} ({} files). /undo reverts it.", a.n, a.changes.len())));
        return Ok(());
    }
}

fn outcome(a: &crate::race::Attempt) -> String {
    let check = if a.checked { paint("32", "✓ check") } else { dim("· not verified") };
    match &a.error {
        Some(e) => format!("{check} · {}", paint("33", &crate::tools::clip(e, 60))),
        None => format!("{check} · {} files +{} -{}", a.changes.len(), a.added, a.removed),
    }
}

fn command(agent: &mut Agent, cmd: &str) -> Result<Flow> {
    let mut words = cmd.split_whitespace();
    let name = words.next().unwrap_or("");
    let args: Vec<&str> = words.collect();
    match name {
        "help" | "?" => println!("{HELP}"),
        "memory" => {
            let m = agent.memory.as_ref().ok_or_else(|| anyhow!("memory is unavailable: no config directory"))?;
            match args.as_slice() {
                [] if m.entries().is_empty() => println!("Nothing remembered yet."),
                [] => print!("{}", m.render()),
                ["rm", n] => {
                    let (k, note) = m.remove(n.parse().map_err(|_| anyhow!("usage: /memory rm N"))?)?;
                    println!("Forgot [{k}] {note}");
                }
                _ => bail!("usage: /memory [rm N]"),
            }
        }
        "exit" | "quit" | "q" => return Ok(Flow::Exit),
        "undo" => {
            let prompt = agent.undo()?;
            println!("{}", paint("32", "Reverted files and conversation to before the last prompt."));
            return Ok(prompt.map_or(Flow::Continue, Flow::Prefill));
        }
        "rewind" => {
            let Some(n) = args.first() else {
                list_checkpoints(agent);
                return Ok(Flow::Continue);
            };
            let n: usize = n.trim_start_matches('#').parse().map_err(|_| anyhow!("usage: /rewind N [code|chat]"))?;
            let (code, chat) = match args.get(1).copied() {
                None | Some("both") => (true, true),
                Some("code") => (true, false),
                Some("chat") => (false, true),
                Some(other) => bail!("unknown rewind target `{other}`; use code, chat or both"),
            };
            let prompt = agent.rewind(n, code, chat)?;
            let what = match (code, chat) {
                (true, true) => "files and conversation",
                (true, false) => "files",
                _ => "conversation",
            };
            println!("{}", paint("32", &format!("Restored {what} to checkpoint #{n}.")));
            return Ok(prompt.map_or(Flow::Continue, Flow::Prefill));
        }
        "redo" => {
            agent.redo()?;
            println!("{}", paint("32", "Put back what the last rewind removed."));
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
            agent.session = agent.session.fork(agent.root(), upto)?;
            agent.undone.clear();
            agent.reset_focus(agent.session.focus.clone())?;
            println!(
                "{}",
                paint(
                    "32",
                    &format!("Now in session {}; {was} is unchanged (eviq --resume {was}). Files were not touched.", agent.session.id)
                )
            );
            return Ok(prompt.map_or(Flow::Continue, Flow::Prefill));
        }
        "name" => {
            let name = args.join(" ");
            if name.is_empty() {
                bail!("usage: /name NAME");
            }
            agent.session.record(crate::session::Record::Name { name: name.clone() })?;
            println!("Named this session `{name}`.");
        }
        "copy" => {
            let reply = agent
                .session
                .messages
                .iter()
                .rev()
                .map(crate::message::Message::text)
                .zip(agent.session.messages.iter().rev())
                .find(|(t, m)| m.role == crate::message::Role::Assistant && !t.trim().is_empty())
                .map(|(t, _)| t)
                .ok_or_else(|| anyhow!("no reply to copy yet"))?;
            copy(reply.trim());
            println!("Copied the last reply ({} characters).", reply.trim().chars().count());
        }
        "export" => {
            let path = match args.first() {
                Some(p) => agent.root().join(p),
                None => agent.root().join(format!("eviq-{}.md", agent.session.id)),
            };
            std::fs::write(&path, agent.transcript())?;
            println!("Wrote {}.", path.display());
        }
        "checkpoints" => list_checkpoints(agent),
        "diff" => print_diff(agent, args.first().copied())?,
        "check" => {
            match args.join(" ").trim() {
                "" => {}
                "off" => agent.settings.check = None,
                cmd => agent.settings.check = Some(cmd.to_string()),
            }
            println!("check: {}", agent.settings.check.as_deref().unwrap_or("off"));
        }
        "mode" => {
            if let Some(m) = args.first() {
                agent.policy.mode = match *m {
                    "plan" => Mode::Plan,
                    "ask" => Mode::Ask,
                    "guarded" => Mode::Guarded,
                    "auto" => Mode::Auto,
                    "full" => Mode::Full,
                    other => bail!("unknown mode `{other}`; use plan, ask, guarded, auto or full"),
                };
                crate::sandbox::full_access(agent.policy.mode == Mode::Full);
                if agent.policy.mode == Mode::Full {
                    println!("{}", paint("1", "full access: no approvals, no sandbox. Every change is still rewindable."));
                }
            }
            println!("mode: {}", mode_name(agent.policy.mode));
        }
        "model" => {
            let m = args.first().ok_or_else(|| anyhow!("usage: /model NAME"))?;
            std::sync::Arc::get_mut(&mut agent.provider).ok_or_else(|| anyhow!("provider is busy"))?.set_model(m);
            println!("model: {}", agent.provider.label());
        }
        "plan" => {
            let plan = render_plan(&agent.session.plan);
            println!("{}", if plan.is_empty() { "No plan yet.".into() } else { plan });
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
            println!("focus: {}", if list.is_empty() { "(empty)".into() } else { list.join(", ") });
        }
        "context" => {
            let s = &agent.session;
            let tokens = crate::context::size(&crate::context::project(s));
            println!(
                "history ≈ {tokens} tokens of {} budget · {} messages · folded below #{} · condensed below #{}",
                agent.settings.context,
                s.messages.len(),
                s.fold,
                s.drop
            );
        }
        "usage" => println!("{}", usage_line(&agent.session.usage)),
        "new" | "clear" => {
            let dir = agent.session.dir.clone().ok_or_else(|| anyhow!("this session is not persisted"))?;
            agent.session = crate::session::Session::create(&dir, agent.root())?;
            agent.undone.clear();
            agent.reset_focus(BTreeSet::new())?;
            println!("Started session {}.", agent.session.id);
        }
        other => bail!("unknown command /{other}; try /help"),
    }
    Ok(Flow::Continue)
}

fn list_checkpoints(agent: &Agent) {
    let cps = &agent.session.checkpoints;
    if cps.is_empty() {
        println!("No checkpoints yet.");
        return;
    }
    for c in cps.iter().rev().take(30).rev() {
        let kind = if c.prompt { paint("1", "prompt") } else { dim("step  ") };
        println!("  #{:<4} {}  {kind}  {}", c.n, dim(&timestamp(c.time)[11..]), c.label);
    }
    println!("{}", dim("  /rewind N restores files and conversation; add `code` or `chat` for one side."));
}

fn print_diff(agent: &Agent, n: Option<&str>) -> Result<()> {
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
        println!("No changes since checkpoint #{}.", cp.n);
        return Ok(());
    }
    print!("{}", list_changes(&changes, 100));
    let bytes = |m: &snapshot::Manifest, p: &str| m.get(p).and_then(|e| store.get(e.hash).ok()).unwrap_or_default();
    for c in &changes {
        println!("\n{}", paint("1", &c.path));
        let before = if c.kind == ChangeKind::Added { Vec::new() } else { bytes(&old, &c.path) };
        let after = if c.kind == ChangeKind::Deleted { Vec::new() } else { bytes(&now, &c.path) };
        if is_binary(&before) || is_binary(&after) {
            println!("{}", dim(&format!("    binary · {} → {} bytes", before.len(), after.len())));
            continue;
        }
        print!("{}", crate::ui::diff(&c.path, &String::from_utf8_lossy(&before), &String::from_utf8_lossy(&after), 200));
    }
    Ok(())
}
