//! The screen thread: draws the transcript, task panel, cards and input, and turns keys and
//! clicks into messages for the agent.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block as Border, BorderType, Borders, Clear, Paragraph};
use ratatui::{Frame, Terminal};
use tokio::sync::mpsc::UnboundedSender;

use super::block::{self, Block, Body, Call, Done, Tone};
use super::command::{COMMANDS, TIPS};
use super::input::Input;
use super::keys::{Action, KeyMap};
use super::text::{truncate, width, wrap};
use super::theme::{self, Palette};
use super::{Ask, FromUi, ShellOut, Status, ToUi, motion};
use crate::agent::{Approval, Event, Question};
use crate::brief::TaskState;
use crate::cancel::Cancel;
use crate::message::Usage;
use crate::provider::Effort;
use crate::tools::{Status as StepStatus, Step};

pub struct Init {
    pub keys: KeyMap,
    pub history: Option<PathBuf>,
    pub root: PathBuf,
    pub status: Status,
    pub blocks: Vec<Block>,
    pub steer: Arc<Mutex<Vec<String>>>,
    /// Where the unsent message is kept, so a crash or a closed terminal does not lose it.
    pub draft: Option<PathBuf>,
    /// The user's own slash commands: name and description.
    pub custom: Vec<(String, String)>,
}

struct Busy {
    cancel: Cancel,
    since: Instant,
    verb: String,
    streamed: usize,
}

enum Card {
    Approve {
        tool: String,
        title: String,
        detail: String,
        hint: String,
        reply: SyncSender<Approval>,
        feedback: bool,
    },
    Questions {
        list: Vec<Question>,
        at: usize,
        sel: usize,
        marks: Vec<bool>,
        answers: Vec<String>,
        reply: SyncSender<Option<Vec<String>>>,
    },
    Confirm {
        title: String,
        body: String,
        reply: SyncSender<bool>,
    },
    Pick {
        title: String,
        options: Vec<String>,
        sel: usize,
        reply: SyncSender<Option<usize>>,
    },
    /// The device is struggling; asks whether to pause. Answered on screen.
    Strain {
        reason: String,
    },
    /// /chrome: the browser's settings.
    Chrome {
        status: String,
        sel: usize,
    },
    /// Picks a saved login to remove.
    Logins {
        list: Vec<String>,
        sel: usize,
    },
    /// Fields typed on screen, such as a new login; secret fields show dots.
    Form {
        title: String,
        fields: Vec<(String, String, bool)>,
        at: usize,
    },
    /// A habit the scout noticed, to remember or dismiss.
    Habit(crate::scout::Habit),
}

const CHROME_MENU: [&str; 6] = [
    "Add a saved login",
    "Remove a saved login",
    "Clear cookies, sign-in tokens and site data",
    "Remove all saved logins",
    "Reset the browser profile",
    "Install Chrome for Testing",
];

enum Answer {
    Approve(Approval),
    Questions(Option<Vec<String>>),
    Confirm(bool),
    Pick(Option<usize>),
}

enum CardAct {
    Keep,
    Edit,
    Answer(Answer),
    /// A choice in the /chrome menu.
    Chrome(usize),
}

impl Card {
    fn answer(self, a: Answer) {
        match (self, a) {
            (Card::Approve { reply, .. }, Answer::Approve(x)) => drop(reply.send(x)),
            (Card::Questions { reply, .. }, Answer::Questions(x)) => drop(reply.send(x)),
            (Card::Confirm { reply, .. }, Answer::Confirm(x)) => drop(reply.send(x)),
            (Card::Pick { reply, .. }, Answer::Pick(x)) => drop(reply.send(x)),
            _ => {}
        }
    }

    /// Whether the input box stays open to type into this card.
    fn takes_text(&self) -> bool {
        matches!(self, Card::Questions { .. } | Card::Approve { feedback: true, .. })
    }
}

struct Popup {
    items: Vec<(String, String)>,
    sel: usize,
    start: usize,
}

pub struct App {
    p: &'static Palette,
    keys: KeyMap,
    tx: UnboundedSender<FromUi>,
    steer: Arc<Mutex<Vec<String>>>,
    root: PathBuf,
    history: Option<PathBuf>,
    blocks: Vec<Block>,
    /// The block streamed text or thinking goes into.
    stream: Option<usize>,
    /// The panel a /btw answer streams into.
    aside: Option<usize>,
    input: Input,
    status: Status,
    task: Option<TaskState>,
    busy: Option<Busy>,
    cards: VecDeque<Card>,
    /// Messages for after the task.
    queue: Vec<String>,
    /// Messages handed over with send now that the agent has not read yet.
    pending: Vec<String>,
    panel: Option<bool>,
    browse: Option<usize>,
    /// Lines scrolled up from the latest output; 0 follows it.
    scroll: usize,
    last_total: usize,
    popup: Option<Popup>,
    dismissed: Option<String>,
    files: Option<Vec<String>>,
    turn_usage: Usage,
    think_change: Option<Instant>,
    toast: Option<(String, Instant)>,
    quit_armed: Option<Instant>,
    /// Screen row of each visible block's first line, for clicks.
    heads: Vec<(u16, usize)>,
    start: Instant,
    /// Terminal tab title last sent, so a redraw does not rewrite it.
    shown_title: Option<String>,
    quit: bool,
    clear: bool,
    /// `plan` calls whose result redraws the checklist.
    plan_ids: Vec<String>,
    draft: Option<PathBuf>,
    custom: Vec<(String, String)>,
    draft_saved: String,
    draft_changed: Option<Instant>,
    /// Device pressure: when it was last read, how many readings in a row were strained, and
    /// until when (or whether at all) to ask again.
    strain_at: Instant,
    strained: u8,
    strain_quiet: Option<Instant>,
    strain_off: bool,
    /// Clicks fold blocks; off, the terminal's own text selection works.
    mouse: bool,
    /// Code related to the message being typed, from the local index, found off the screen thread.
    related: Vec<String>,
    related_due: Option<Instant>,
    related_ask: Option<std::sync::mpsc::Sender<String>>,
    related_got: Option<Receiver<(String, Vec<String>)>>,
}

type Screen = Terminal<CrosstermBackend<std::io::Stdout>>;

pub fn run(rx: Receiver<ToUi>, tx: UnboundedSender<FromUi>, init: Init) -> Result<()> {
    let enhanced = setup()?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore(enhanced);
        hook(info);
    }));
    let result = (|| {
        let mut term = Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
        let mut app = App::new(init, tx.clone());
        let r = app.run(&mut term, &rx);
        if let Some(b) = &app.busy {
            b.cancel.fire();
        }
        app.save_history();
        app.save_draft(true);
        r
    })();
    restore(enhanced);
    let _ = tx.send(FromUi::Quit);
    result
}

fn setup() -> Result<bool> {
    use crossterm::event::{EnableBracketedPaste, EnableMouseCapture, KeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
    use crossterm::terminal::{EnterAlternateScreen, enable_raw_mode, supports_keyboard_enhancement};
    enable_raw_mode()?;
    let mut out = std::io::stdout();
    // Start from a blank screen, so nothing typed before Eviq took over shows through.
    crossterm::execute!(
        out,
        EnterAlternateScreen,
        crossterm::terminal::Clear(crossterm::terminal::ClearType::All),
        crossterm::cursor::MoveTo(0, 0),
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let enhanced = supports_keyboard_enhancement().unwrap_or(false);
    if enhanced {
        crossterm::execute!(out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
    }
    Ok(enhanced)
}

pub(super) fn restore(enhanced: bool) {
    use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, PopKeyboardEnhancementFlags};
    use crossterm::terminal::{LeaveAlternateScreen, disable_raw_mode};
    let mut out = std::io::stdout();
    if enhanced {
        let _ = crossterm::execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = crossterm::execute!(out, DisableBracketedPaste, DisableMouseCapture, LeaveAlternateScreen, crossterm::cursor::Show);
    let _ = disable_raw_mode();
}

/// Puts text on the clipboard through the terminal (OSC 52), so it also works over SSH.
fn osc52(text: &str) {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{data}\x07");
    let _ = out.flush();
}

/// A desktop notification through the terminal (OSC 9; iTerm2, WezTerm, Windows Terminal, Ghostty
/// and others show it) and a bell, which most terminals turn into a badge or a bounce.
fn notify(text: &str) {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]9;{clean}\x07\x07");
    let _ = out.flush();
}

/// Fuzzy file match: every query character in order, with bonuses for runs and segment starts.
fn fuzzy(q: &str, path: &str) -> Option<i64> {
    let ql: Vec<char> = q.to_lowercase().chars().collect();
    let pl: Vec<char> = path.to_lowercase().chars().collect();
    let base = pl.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    let (mut score, mut qi, mut prev) = (0i64, 0usize, None::<usize>);
    for (i, c) in pl.iter().enumerate() {
        if qi < ql.len() && *c == ql[qi] {
            score += 10;
            if prev.is_some_and(|p| p + 1 == i) {
                score += 15;
            }
            if i == 0 || matches!(pl[i - 1], '/' | '_' | '-' | '.') {
                score += 20;
            }
            if i >= base {
                score += 5;
            }
            prev = Some(i);
            qi += 1;
        }
    }
    (qi == ql.len()).then(|| score - pl.len() as i64 / 4)
}

/// Reads plan steps back from the `plan` tool's output.
fn parse_plan(text: &str) -> Vec<Step> {
    text.lines()
        .filter_map(|l| {
            let (status, rest) = if let Some(r) = l.strip_prefix("[x] ") {
                (StepStatus::Done, r)
            } else if let Some(r) = l.strip_prefix("[>] ") {
                (StepStatus::Active, r)
            } else {
                (StepStatus::Pending, l.strip_prefix("[ ] ")?)
            };
            Some(Step { text: rest.to_string(), status })
        })
        .collect()
}

fn verb(tool: &str) -> &'static str {
    match tool {
        "read" | "outline" => "Reading",
        "grep" | "find" | "search" | "recall" => "Searching",
        "edit" | "write" | "apply_patch" => "Editing",
        "shell" | "jobs" | "diagnostics" => "Running",
        "fetch" | "web_search" | "browser" => "Browsing",
        "computer" => "Using the desktop",
        "task" => "Delegating",
        "plan" => "Planning",
        "ask" => "Asking",
        _ => "Working",
    }
}

/// Good news, plain information, or something the user should notice.
fn notice_tone(t: &str) -> Tone {
    let lower = t.to_ascii_lowercase();
    let routine = ["Verification", "Attached", "Focused", "Allowed for this session", "Subagents start"];
    if t.starts_with("Fix proved") {
        Tone::Good
    } else if (t.starts_with("check:") && !(lower.contains("fail") || lower.contains("error"))) || routine.iter().any(|p| t.starts_with(p))
    {
        Tone::Info
    } else {
        Tone::Warn
    }
}

fn compact(b: &Body) -> bool {
    matches!(b, Body::Calls(_) | Body::Note(..))
}

fn command_row(name: &str, detail: &str) -> String {
    let (args, about) = detail.split_once("  ").unwrap_or(("", detail));
    format!("/{:<34} {about}\n", format!("{name} {args}").trim_end())
}

fn full_help(custom: &[(String, String)], keys: &KeyMap) -> String {
    let mut body = String::new();
    for (name, detail) in COMMANDS {
        body.push_str(&command_row(name, detail));
    }
    if !custom.is_empty() {
        body.push_str("\nYour commands:\n");
        for (name, detail) in custom {
            body.push_str(&format!("/{name:<34} {detail}\n"));
        }
    }
    body.push_str(&format!(
        "\n{TIPS}\n\nKeys: {} interrupt · {} send now · {} browse and fold · {} task panel · {} thinking · {} mode · /keys for all",
        keys.label(Action::Interrupt),
        keys.label(Action::SendNow),
        keys.label(Action::Browse),
        keys.label(Action::Panel),
        keys.label(Action::Think),
        keys.label(Action::Mode)
    ));
    body
}

fn compact_help(keys: &KeyMap) -> String {
    format!(
        "Core\n  /think [level]      thinking depth\n  /mode [mode]        permission mode\n  /model NAME         switch model\n  /check [CMD|off]    verify every change\n\nPower\n  /race [2-8] PROMPT  parallel attempts; adopt the best\n  /max [2-8] PROMPT   subagent teams; heavy token use\n  /tasks plan/run     persistent multi-session tasks\n  /review [BRANCH]    independent code review\n\nSession\n  /undo, /rewind      step back\n  /diff [N]           inspect changes\n  /context, /usage    context and tokens\n  /memory             durable memories\n\nInput\n  !CMD shell · @path file\n  Enter queues while busy · {} sends after this step\n\n/help COMMAND feature detail · /COMMAND-help also works\n/help all everything · /keys keys · /tutorial tour",
        keys.label(Action::SendNow)
    )
}

fn canonical_help_topic(topic: &str) -> &str {
    match topic.trim_start_matches('/') {
        "token" | "tokens" => "usage",
        "quit" | "q" => "exit",
        "task" => "tasks",
        "clear" => "new",
        "checkpoints" => "rewind",
        other => other,
    }
}

fn help_shortcut<'a>(name: &'a str, custom: &[(String, String)]) -> Option<&'a str> {
    let command = name.strip_prefix('/')?;
    let topic = command.strip_suffix("-help")?;
    (!custom.iter().any(|(n, _)| n == command)).then_some(topic)
}

fn command_detail(topic: &str) -> Option<&'static str> {
    match topic {
        "help" => Some(
            "Usage: /help, /help COMMAND, /help all, or /COMMAND-help\n\n/help alone shows the short command map. /help COMMAND or /COMMAND-help explains one feature; /help all lists every command and input convention.",
        ),
        "race" => Some(
            "Usage: /race [2-8] PROMPT\n\nRuns independent attempts in private workspace copies at the same time. Each attempt can be inspected as a diff; you adopt one or discard all. With /check configured, attempts are ranked by that check.\n\nUse it when several sound implementations are plausible. Default: 3 attempts.",
        ),
        "max" => Some(
            "Usage: /max [2-8] PROMPT\n\nEviq Max is the maximum-capability mode: parallel attempts, each with its own subagent team, exploration, implementation, verification and review. Token cost is intentionally not minimized.\n\nUse it for hard or important work, not routine edits. Default: 4 attempts; Eviq asks before starting because paid API cost can be substantial.",
        ),
        "team" => Some(
            "Usage: /team [ROLE] PROMPT\n\nRuns a writing subagent or subagent team in a private workspace copy, then merges back only completed changes. Default ROLE: `fix` (explore → implement → test → review, with rework). `docs` writes and reviews documentation; custom roles in `.eviq/agents` or the user config are available too. Read-only roles such as `review` are not valid here. The model can also delegate independent writing subagents in parallel; each gets its own copy and overlapping edits conflict instead of being guessed. Eviq asks before starting because teams use several times the tokens of a normal prompt. `/undo` reverts the merged result.",
        ),
        "tasks" => Some(
            "Usage: /tasks, /tasks plan PROMPT, /tasks add TITLE [after N,N], /tasks show N, /tasks run [1-8] [max[=2-8]], /tasks start [1-8] [max[=2-8]], /tasks stop, /tasks log, /tasks done N, /tasks cancel N, or /tasks rm N\n\nThe persistent queue coordinates work beyond this conversation. `/tasks plan` asks the model to decompose a large objective into self-contained worker briefs, write scopes and deterministic checks; validates the dependency graph, shows the exact plan, and queues it only after approval. `/tasks run` streams a durable runner in the foreground; `/tasks start` detaches the same one-shot runner so this chat remains usable. `/tasks stop` requeues active worker tasks without merging unproven changes, and `/tasks log` inspects background output. Ready tasks get resumable sessions and up to N run at once in isolated workspace copies. Central tasks close only after exact diffs stay inside their approved write scope, merge, and pass deterministic task/project checks. Default: 2 workers; use 1 for serial isolated execution. Add `max` or `max=N` to run every worker through Eviq Max with N parallel reviewed attempts; Eviq asks before starting because workers use model tokens, much more in Max mode. If `/undo` restores the workspace before a completed task, the task is requeued instead of being silently lost.",
        ),
        "check" => Some(
            "Usage: /check CMD, or /check off\n\nSets the command Eviq runs after changes. The result becomes evidence for repair and verification. Use the fastest command that really proves the change, such as a focused test, type check or project test suite.",
        ),
        "think" => Some(
            "Usage: /think low|medium|high|xhigh|max\n\nControls how much reasoning the model is asked to spend. Higher levels can help difficult design and repair work; lower levels are faster and cheaper. ctrl+t cycles levels.",
        ),
        "mode" => Some(
            "Usage: /mode plan|ask|guarded|go|auto|full\n\nControls what Eviq may do: plan is read-only, ask confirms actions, guarded is the balanced default, go runs ordinary work inside the sandbox and still asks before a delete, a push, an install, or the network, auto permits ordinary workspace work, and full disables the sandbox and approvals. shift+tab cycles modes and never lands on full.",
        ),
        "review" => Some(
            "Usage: /review [BRANCH]\n\nA read-only reviewer inspects uncommitted changes, or everything since BRANCH. It reports concrete bugs, security issues, missing tests and breaking changes; it does not edit files.",
        ),
        "fork" => Some(
            "Usage: /fork [N]\n\nContinues the conversation in a new session branched at checkpoint N, or at the current state when N is omitted. Use it to explore an alternative without losing this session.",
        ),
        "skills" => Some(
            "Usage: /skills, /skills adopt SOURCE NAME, or /skills reject SOURCE NAME\n\nThe skill library lists every skill on this machine by the tool that installed it: Eviq, Claude Code, Codex, Cursor, OpenCode, Gemini CLI and ~/.agents. Adopting a skill uses it where it is, with no copy or reinstall, after a static audit. If the skill changes later, it stops loading until you adopt it again.",
        ),
        "memory" => Some(
            "Usage: /memory, or /memory rm N\n\nShows durable memories Eviq keeps about you and removes one by number. Memories are user-visible and editable; importing data from another agent must be an explicit user-approved action.",
        ),
        "usage" => Some(
            "Usage: /usage\n\nShows token use for this session, including input, output and cache activity when the provider reports it. Use /context for prompt-window pressure rather than billing-style usage.\n\nAliases: /token-help and /tokens-help open this topic.",
        ),
        "context" => Some(
            "Usage: /context\n\nShows context-window use and fold state. Use it when a long task approaches the model's limit or when you need to understand what Eviq still has in active context.",
        ),
        "watch" => Some(
            "Usage: /watch on|off\n\nWhen enabled, saving a new comment ending in eviq! asks Eviq to make the change, and eviq? asks a question. Only newly written comments count.",
        ),
        "computer" => Some(
            "Usage: /computer on|off\n\nEnables an isolated Linux desktop. Configure allowed apps in [computer_apps]. The real desktop is not accessible.",
        ),
        "chrome" => Some(
            "Usage: /chrome\n\nOpens browser settings: profile, cookies/site data and saved logins. Saved passwords are filled into pages only after approval and are never shown to the model.",
        ),
        "tutorial" => Some(
            "Usage: /tutorial\n\nOpens the guided tour of everyday Eviq work: prompts, checkpoints, verification, permissions, models, keys and recovery.",
        ),
        "model" => Some(
            "Usage: /model NAME\n\nSwitches the model and rebuilds Eviq's runtime contract for its capabilities. Explicitly configured token, context, step and temperature limits stay in force.",
        ),
        "undo" => Some(
            "Usage: /undo\n\nReverts files and conversation to before the last prompt. The prompt is put back in the input so it can be edited instead of retyped. If this removes work completed by an agent or persistent background task, that task is requeued so the work is not silently lost.",
        ),
        "redo" => Some("Usage: /redo\n\nPuts back what the most recent /undo or /rewind removed."),
        "rewind" => Some(
            "Usage: /rewind [N] [code|chat|both]\n\nWithout N, lists checkpoints. With N, restores files and conversation to that checkpoint; use code or chat to restore only one side. Agent or background-task completions removed by a code restore are requeued.",
        ),
        "diff" => Some("Usage: /diff [N]\n\nShows file changes since checkpoint N. Without N, uses the latest prompt checkpoint."),
        "plan" => Some("Usage: /plan\n\nShows the current checklist Eviq is working through."),
        "compact" => {
            Some("Usage: /compact\n\nFolds older tool results in the model context. The full transcript and recent messages are unchanged.")
        }
        "focus" => Some(
            "Usage: /focus, /focus +path, or /focus -path\n\nFocused files are shown fresh on every model request. Add paths with + and remove them with -; /focus alone lists the set.",
        ),
        "btw" => Some(
            "Usage: /btw QUESTION\n\nAsks a side question without making it part of the main conversation. Useful when a small answer should not derail the current task.",
        ),
        "name" => Some("Usage: /name NAME\n\nNames this session so `eviq --resume NAME` can continue it later."),
        "copy" => Some("Usage: /copy\n\nCopies the last reply to the clipboard. ctrl+y does the same."),
        "export" => Some(
            "Usage: /export [FILE]\n\nWrites the conversation as Markdown. Existing files are not overwritten, except Eviq's own export for this session.",
        ),
        "main" => {
            Some("Usage: /main\n\nAsks the main model the question the scout just answered, when you want the stronger model's answer too.")
        }
        "init" => {
            Some("Usage: /init\n\nAsks Eviq to inspect the repository and write project instructions for the current ecosystem profile.")
        }
        "mouse" => Some("Usage: /mouse\n\nToggles mouse text selection. f2 does the same."),
        "pause" => Some("Usage: /pause\n\nPauses Eviq and freezes its commands. ctrl+r resumes."),
        "resume" => Some(
            "Usage: /resume [ID]\n\nContinues after a pause. In the Claude Code profile, opens a closed session in this workspace when Eviq is not paused. ctrl+r also resumes after a pause.",
        ),
        "new" => Some("Usage: /new\n\nStarts a fresh conversation in the same workspace. The previous session remains resumable."),
        "exit" => Some("Usage: /exit\n\nQuits Eviq. /quit and /q are aliases."),
        "keys" => Some(
            "Usage: /keys\n\nShows every keybinding and how to customize it. The help footer only shows the few keys needed most often.",
        ),
        _ => None,
    }
}

fn topic_help(topic: &str, custom: &[(String, String)]) -> Option<String> {
    let topic = canonical_help_topic(topic.trim_start_matches('/'));
    if let Some((_, detail)) = COMMANDS.iter().find(|(name, _)| *name == topic) {
        let (_, about) = detail.split_once("  ").unwrap_or(("", detail));
        let mut body = format!("/{topic} — {about}\n\n");
        if let Some(detail) = command_detail(topic) {
            body.push_str(detail);
        } else {
            body.push_str("No extended note yet. /help all lists every command.");
        }
        return Some(body);
    }
    custom.iter().find(|(name, _)| name == topic).map(|(name, detail)| format!("/{name} — {detail}\n\nYour project command."))
}

impl App {
    fn new(init: Init, tx: UnboundedSender<FromUi>) -> Self {
        let history = init
            .history
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| t.lines().filter_map(|l| serde_json::from_str::<String>(l).ok()).collect())
            .unwrap_or_default();
        let mut app = Self {
            p: theme::palette(),
            keys: init.keys,
            tx,
            steer: init.steer,
            root: init.root,
            history: init.history,
            blocks: init.blocks,
            stream: None,
            aside: None,
            input: Input::with_history(history),
            status: init.status,
            task: None,
            busy: None,
            cards: VecDeque::new(),
            queue: Vec::new(),
            pending: Vec::new(),
            panel: None,
            browse: None,
            scroll: 0,
            last_total: 0,
            popup: None,
            dismissed: None,
            files: None,
            turn_usage: Usage::default(),
            think_change: None,
            toast: None,
            quit_armed: None,
            heads: Vec::new(),
            start: Instant::now(),
            shown_title: None,
            quit: false,
            clear: false,
            plan_ids: Vec::new(),
            draft: init.draft,
            custom: init.custom,
            draft_saved: String::new(),
            draft_changed: None,
            strain_at: Instant::now(),
            strained: 0,
            strain_quiet: None,
            strain_off: false,
            mouse: true,
            related: Vec::new(),
            related_due: None,
            related_ask: None,
            related_got: None,
        };
        let (ask, asked) = std::sync::mpsc::channel::<String>();
        let (found, got) = std::sync::mpsc::channel();
        let root = app.root.clone();
        let spawned = std::thread::Builder::new().name("eviq-related".into()).spawn(move || {
            while let Ok(mut draft) = asked.recv() {
                while let Ok(newer) = asked.try_recv() {
                    draft = newer;
                }
                let places = crate::index::hint(&root, &draft).unwrap_or_default();
                if found.send((draft, places)).is_err() {
                    break;
                }
            }
        });
        if spawned.is_ok() {
            app.related_ask = Some(ask);
            app.related_got = Some(got);
        }
        if let Some(text) = app.draft.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).filter(|t| !t.trim().is_empty()) {
            app.input.set(&text);
            app.draft_saved = text;
            app.toast("Restored the message you had not sent");
        }
        app
    }

    /// Reads device pressure every two seconds while Eviq works, and asks to pause after six
    /// seconds of strain. Returns whether a card appeared.
    fn watch_strain(&mut self) -> bool {
        if self.busy.is_none() || crate::pressure::paused() || self.strain_off || self.strain_at.elapsed() < Duration::from_secs(2) {
            return false;
        }
        self.strain_at = Instant::now();
        let Some(mut reason) = crate::pressure::judge(&crate::pressure::read()) else {
            self.strained = 0;
            return false;
        };
        self.strained = self.strained.saturating_add(1);
        let quiet = self.strain_quiet.is_some_and(|t| Instant::now() < t);
        if self.strained < 3 || quiet || self.cards.iter().any(|c| matches!(c, Card::Strain { .. })) {
            return false;
        }
        if let Some((cmd, mib)) = crate::pressure::heaviest().filter(|(_, mib)| *mib >= 256) {
            reason.push_str(&format!("; `{cmd}`, started by Eviq, uses {:.1} GB", mib as f32 / 1024.0));
        }
        self.cards.push_back(Card::Strain { reason });
        true
    }

    /// Asks for code related to the draft once typing pauses, and takes the answer when it is
    /// still about the current draft. Returns whether the shown list changed.
    fn watch_related(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.related_got {
            while let Ok((draft, places)) = rx.try_recv() {
                if draft == self.input.text && places != self.related {
                    self.related = places;
                    changed = true;
                }
            }
        }
        if self.related_due.is_some_and(|t| Instant::now() >= t) {
            self.related_due = None;
            let t = self.input.text.trim();
            if t.chars().count() >= 8 && !t.starts_with(['/', '!']) {
                if let Some(tx) = &self.related_ask {
                    let _ = tx.send(self.input.text.clone());
                }
            } else if !self.related.is_empty() {
                self.related.clear();
                changed = true;
            }
        }
        changed
    }

    fn toggle_mouse(&mut self) {
        use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
        self.mouse = !self.mouse;
        let done = if self.mouse {
            crossterm::execute!(std::io::stdout(), EnableMouseCapture)
        } else {
            crossterm::execute!(std::io::stdout(), DisableMouseCapture)
        };
        if done.is_ok() {
            let key = self.keys.label(Action::Mouse);
            self.toast(if self.mouse {
                format!("Mouse clicks fold blocks again · {key} selects text")
            } else {
                format!("Select text with the mouse now · {key} turns clicks back on")
            });
        }
    }

    fn toggle_pause(&mut self) {
        if crate::pressure::paused() {
            crate::pressure::resume();
            self.toast("Resumed");
        } else {
            crate::pressure::pause();
            self.toast(format!("Paused · {} resumes", self.keys.label(Action::Pause)));
        }
    }

    /// Runs a /chrome menu choice. Logins never leave the screen thread, so a password typed here
    /// never reaches the conversation; profile changes run on the agent side, which owns Chrome.
    fn chrome(&mut self, choice: usize) {
        match choice {
            0 => self.cards.push_back(Card::Form {
                title: "Save a login for Eviq's browser".into(),
                fields: vec![
                    ("Site".into(), String::new(), false),
                    ("User name".into(), String::new(), false),
                    ("Password".into(), String::new(), true),
                ],
                at: 0,
            }),
            1 => {
                let list: Vec<String> = crate::browser::vault::list().iter().map(|l| format!("{} — {}", l.site, l.user)).collect();
                if list.is_empty() {
                    self.toast("No saved logins");
                } else {
                    self.cards.push_back(Card::Logins { list, sel: 0 });
                }
            }
            3 => match crate::browser::vault::clear() {
                Ok(()) => self.toast("Removed all saved logins"),
                Err(e) => self.toast(format!("{e:#}")),
            },
            2 | 4 | 5 => {
                let arg = ["", "", "clear-site-data", "", "reset", "install"][choice];
                let _ = self.tx.send(FromUi::Submit(format!("/chrome {arg}")));
            }
            _ => {}
        }
    }

    /// Keeps the unsent message on disk, at most every second and a half while it changes.
    fn save_draft(&mut self, now: bool) {
        let Some(path) = self.draft.clone() else { return };
        if self.input.text == self.draft_saved {
            self.draft_changed = None;
            return;
        }
        let since = *self.draft_changed.get_or_insert_with(Instant::now);
        if !now && since.elapsed() < Duration::from_millis(1500) {
            return;
        }
        let text = self.input.text.clone();
        let done = if text.trim().is_empty() {
            std::fs::remove_file(&path).is_ok() || !path.exists()
        } else {
            crate::snapshot::durable_write(&path, text.as_bytes(), Some(0o600)).is_ok()
        };
        if done {
            self.draft_saved = text;
            self.draft_changed = None;
        }
    }

    fn save_history(&self) {
        let Some(path) = &self.history else { return };
        let h = self.input.history();
        let text: String =
            h[h.len().saturating_sub(1000)..].iter().filter_map(|l| serde_json::to_string(l).ok()).map(|l| l + "\n").collect();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }

    fn run(&mut self, term: &mut Screen, rx: &Receiver<ToUi>) -> Result<()> {
        let mut dirty = true;
        loop {
            loop {
                match rx.try_recv() {
                    Ok(m) => {
                        self.on_msg(m);
                        dirty = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if super::SHUTDOWN.load(std::sync::atomic::Ordering::SeqCst) {
                // The signal handler restores the terminal and exits; drawing now would undo it.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            if self.quit {
                return Ok(());
            }
            if self.clear {
                // Blank the screen and forget the last frame, so the next one is painted in full.
                // (Terminal::clear would ask the terminal for the cursor position, which some
                // terminals never answer.)
                crossterm::execute!(std::io::stdout(), crossterm::terminal::Clear(crossterm::terminal::ClearType::All))?;
                term.swap_buffers();
                self.clear = false;
                dirty = true;
            }
            let moving = self.animating();
            if dirty || moving {
                term.draw(|f| self.draw(f))?;
                dirty = false;
            }
            self.save_draft(false);
            if self.watch_strain() || self.watch_related() {
                dirty = true;
            }
            if event::poll(Duration::from_millis(if moving { 33 } else { 200 }))? {
                loop {
                    let ev = event::read()?;
                    self.on_term(ev);
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
                dirty = true;
            }
        }
    }

    fn ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn effort(&self) -> Effort {
        crate::provider::effort().or(self.status.effort).unwrap_or(if self.status.model.starts_with("anthropic/") {
            Effort::High
        } else {
            Effort::Medium
        })
    }

    fn animating(&self) -> bool {
        self.busy.is_some() || self.toast.is_some() || self.think_change.is_some()
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    fn push(&mut self, b: Block) {
        self.stream = None;
        if let Some(i) = self.aside.take() {
            self.blocks[i].touch();
        }
        self.blocks.push(b);
    }

    fn note(&mut self, tone: Tone, text: impl Into<String>) {
        self.push(Block::new(Body::Note(tone, text.into())));
    }

    /// Ends any thinking that is still marked as running.
    fn settle_thinking(&mut self) {
        for b in self.blocks.iter_mut().rev().take(8) {
            if let Body::Thinking { since, secs, .. } = &mut b.body
                && secs.is_none()
            {
                *secs = Some(since.elapsed().as_secs());
                b.touch();
            }
        }
    }

    fn on_msg(&mut self, m: ToUi) {
        match m {
            ToUi::Event(e) => self.on_event(e),
            ToUi::Busy(cancel) => {
                self.busy = Some(Busy { cancel, since: Instant::now(), verb: "Thinking".into(), streamed: 0 });
                self.turn_usage = Usage::default();
                self.stream = None;
            }
            ToUi::Ended { error, interrupted } => self.end_turn(error, interrupted),
            ToUi::Ask(a) => {
                if self.busy.as_ref().is_some_and(|b| b.since.elapsed() >= Duration::from_secs(20)) {
                    notify("Eviq needs your answer");
                }
                self.ask(a);
            }
            ToUi::Note(tone, text) => self.note(tone, text),
            ToUi::Panel { title, body, mono, open } => {
                let mut b = Block::new(Body::Panel { title, body, mono });
                b.open = open;
                self.push(b);
            }
            ToUi::Diffs { title, files, open } => {
                let mut b = Block::new(Body::Diffs { title, files });
                b.open = open;
                self.push(b);
            }
            ToUi::Shell(s) => match s {
                ShellOut::Start { cmd, private } => self.push(Block::new(Body::Shell { cmd, out: String::new(), code: None, private })),
                ShellOut::Line(l) => {
                    if let Some(b) = self.blocks.iter_mut().rev().find(|b| matches!(b.body, Body::Shell { code: None, .. })) {
                        if let Body::Shell { out, .. } = &mut b.body {
                            out.push_str(&l);
                            out.push('\n');
                        }
                        b.touch();
                    }
                }
                ShellOut::End(c) => {
                    if let Some(b) = self.blocks.iter_mut().rev().find(|b| matches!(b.body, Body::Shell { code: None, .. })) {
                        if let Body::Shell { out, code, .. } = &mut b.body {
                            *code = Some(c);
                            b.open = out.lines().count() <= 12;
                        }
                        b.touch();
                    }
                }
            },
            ToUi::Status(s) => self.status = s,
            ToUi::Prefill(t) => {
                if self.input.is_empty() {
                    self.input.set(&t);
                }
            }
            ToUi::Aside(on) => {
                if on {
                    self.push(Block::new(Body::Panel { title: "btw".into(), body: String::new(), mono: false }));
                    self.aside = Some(self.blocks.len() - 1);
                } else {
                    self.aside = None;
                }
            }
            ToUi::Echo(t) => self.push(Block::new(Body::User(t))),
            ToUi::Habit(h) => self.cards.push_back(Card::Habit(h)),
            ToUi::Replay(blocks) => {
                self.blocks = blocks;
                self.stream = None;
                self.aside = None;
                self.scroll = 0;
                self.task = None;
            }
        }
    }

    fn on_event(&mut self, e: Event) {
        match e {
            Event::Text { text } => {
                if let Some(b) = &mut self.busy {
                    b.verb = "Writing".into();
                    b.streamed += text.len();
                }
                if let Some(i) = self.aside {
                    if let Body::Panel { body, .. } = &mut self.blocks[i].body {
                        body.push_str(&text);
                    }
                    self.blocks[i].touch();
                    return;
                }
                self.settle_thinking();
                match self.stream.map(|i| &mut self.blocks[i]) {
                    Some(b) if matches!(b.body, Body::Reply(_)) => {
                        if let Body::Reply(t) = &mut b.body {
                            t.push_str(&text);
                        }
                        b.touch();
                    }
                    _ => {
                        if text.trim().is_empty() {
                            return;
                        }
                        self.push(Block::new(Body::Reply(text.trim_start().to_string())));
                        self.stream = Some(self.blocks.len() - 1);
                    }
                }
            }
            Event::Thinking { text } => {
                if let Some(b) = &mut self.busy {
                    b.verb = "Thinking".into();
                    b.streamed += text.len();
                }
                match self.stream.map(|i| &mut self.blocks[i]) {
                    Some(b) if matches!(b.body, Body::Thinking { secs: None, .. }) => {
                        if let Body::Thinking { text: t, .. } = &mut b.body {
                            t.push_str(&text);
                        }
                        b.touch();
                    }
                    _ => {
                        self.push(Block::new(Body::Thinking { text, since: Instant::now(), secs: None }));
                        self.stream = Some(self.blocks.len() - 1);
                    }
                }
            }
            Event::Call { id, tool, title } => {
                self.settle_thinking();
                if let Some(b) = &mut self.busy {
                    b.verb = format!("{} {}", verb(&tool), title.split_once(' ').map_or("", |x| x.1));
                }
                let call = Call { id, tool: tool.clone(), title, started: Instant::now(), done: None };
                if tool == "plan" {
                    self.stream = None;
                    // The checklist replaces the call line; it is drawn when the plan arrives.
                    self.pending_plan(call);
                    return;
                }
                let joins = block::explores(&tool)
                    && self.stream.is_none()
                    && matches!(self.blocks.last().map(|b| &b.body), Some(Body::Calls(c)) if c.iter().all(|c| block::explores(&c.tool)));
                if joins {
                    if let Some(Block { body: Body::Calls(calls), .. }) = self.blocks.last_mut() {
                        calls.push(call);
                    }
                    if let Some(b) = self.blocks.last_mut() {
                        b.touch();
                    }
                } else {
                    let writes = matches!(tool.as_str(), "edit" | "write" | "apply_patch");
                    let mut b = Block::closed(Body::Calls(vec![call]));
                    b.open = writes;
                    self.push(b);
                }
            }
            Event::Result { id, outcome, .. } => {
                if let Some(b) = &mut self.busy {
                    b.verb = "Thinking".into();
                }
                if self.plan_ids.contains(&id) {
                    if !outcome.error {
                        self.show_plan(parse_plan(&outcome.content));
                    }
                    return;
                }
                for b in self.blocks.iter_mut().rev() {
                    let Body::Calls(calls) = &mut b.body else { continue };
                    let Some(c) = calls.iter_mut().find(|c| c.id == id) else { continue };
                    let lines = outcome.content.lines().count();
                    let content: String = outcome.content.lines().take(60).collect::<Vec<_>>().join("\n");
                    c.done = Some(Done {
                        summary: outcome.summary.clone(),
                        error: outcome.error,
                        content,
                        lines,
                        diff: outcome.diff.as_ref().map(|d| (d.path.clone(), d.before.clone(), d.after.clone())),
                        secs: c.started.elapsed().as_secs_f32(),
                    });
                    b.touch();
                    break;
                }
            }
            Event::External { changes } => {
                let list: Vec<&str> = changes.iter().take(6).map(|c| c.path.as_str()).collect();
                let more = changes.len().saturating_sub(6);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                self.note(Tone::Warn, format!("Changed outside Eviq since the last step: {}{more}", list.join(", ")));
            }
            Event::Checkpoint { n, changes } => {
                let s = if changes.len() == 1 { "" } else { "s" };
                let text = format!("◆ checkpoint #{n} · {} file{s} changed · /undo reverts the prompt", changes.len());
                match self.blocks.last_mut() {
                    Some(b) if matches!(&b.body, Body::Note(Tone::Quiet, t) if t.starts_with("◆ checkpoint")) => {
                        b.body = Body::Note(Tone::Quiet, text);
                        b.touch();
                    }
                    _ => self.note(Tone::Quiet, text),
                }
            }
            Event::Context { tokens, .. } => self.note(Tone::Quiet, format!("◇ older history folded · ~{}k tokens", tokens / 1000)),
            Event::Usage { usage } => self.turn_usage.add(usage),
            Event::Notice { text } => {
                if text.starts_with("Steering: ") {
                    let still = self.steer.lock().map_or(0, |s| s.len());
                    let delivered = self.pending.len().saturating_sub(still);
                    let lines: Vec<String> = self.pending.drain(..delivered).collect();
                    for l in lines {
                        self.push(Block::new(Body::Steer(l)));
                    }
                } else if !text.is_empty() {
                    self.note(notice_tone(&text), text);
                }
            }
            Event::State { state } => self.task = Some(state),
            Event::Action { .. } => {}
        }
    }

    fn ask(&mut self, a: Ask) {
        self.cards.push_back(match a {
            Ask::Approve { tool, title, detail, hint, reply } => Card::Approve { tool, title, detail, hint, reply, feedback: false },
            Ask::Questions { questions, reply } => {
                let n = questions.first().map_or(0, |q| q.options.len());
                Card::Questions { list: questions, at: 0, sel: 0, marks: vec![false; n], answers: Vec::new(), reply }
            }
            Ask::Confirm { title, body, reply } => Card::Confirm { title, body, reply },
            Ask::Pick { title, options, reply } => Card::Pick { title, options, sel: 0, reply },
        });
    }

    fn end_turn(&mut self, error: Option<String>, interrupted: bool) {
        self.settle_thinking();
        let elapsed = self.busy.as_ref().map_or(0.0, |b| b.since.elapsed().as_secs_f32());
        // Someone who waited this long has probably looked away.
        if elapsed >= 20.0 && !interrupted {
            notify(if error.is_some() { "Eviq stopped with an error" } else { "Eviq is done" });
        }
        for b in &mut self.blocks {
            let mut changed = false;
            if let Body::Calls(calls) = &mut b.body {
                for c in calls.iter_mut().filter(|c| c.done.is_none()) {
                    c.done =
                        Some(Done { summary: "interrupted".into(), error: true, content: String::new(), lines: 0, diff: None, secs: 0.0 });
                    changed = true;
                }
            }
            if changed {
                b.touch();
            }
        }
        self.busy = None;
        self.stream = None;
        self.plan_ids.clear();
        if interrupted {
            self.note(Tone::Quiet, "◼ Interrupted. Tell Eviq what to do instead, or press ↑ to edit your message.");
        }
        if let Some(e) = error {
            self.note(Tone::Bad, e);
        } else if self.turn_usage.output > 0 {
            let u = crate::ui::usage_line(&self.turn_usage);
            self.note(Tone::Quiet, format!("{} · {u}", block::duration(elapsed)));
        }
        let left: Vec<String> = self.steer.lock().map(|mut s| s.drain(..).collect()).unwrap_or_default();
        self.pending.clear();
        let mut next: Vec<String> = left.into_iter().chain(self.queue.drain(..)).collect();
        if next.is_empty() {
            return;
        }
        if interrupted {
            // After an interruption, waiting messages come back for editing instead of running.
            if !self.input.is_empty() {
                next.push(self.input.take());
            }
            self.input.set(&next.join("\n"));
            return;
        }
        let mut batch: Vec<String> = Vec::new();
        for line in next {
            if line.starts_with('/') || line.starts_with('!') {
                if !batch.is_empty() {
                    self.submit(batch.join("\n\n"));
                    batch.clear();
                }
                self.submit(line);
            } else {
                batch.push(line);
            }
        }
        if !batch.is_empty() {
            self.submit(batch.join("\n\n"));
        }
    }

    fn pending_plan(&mut self, call: Call) {
        self.plan_ids.push(call.id);
    }

    fn show_plan(&mut self, steps: Vec<Step>) {
        let since_prompt = self.blocks.iter().rposition(|b| matches!(b.body, Body::User(_))).map_or(0, |i| i + 1);
        if let Some(b) = self.blocks[since_prompt..].iter_mut().rev().find(|b| matches!(b.body, Body::Plan(_))) {
            b.body = Body::Plan(steps);
            b.touch();
            return;
        }
        self.push(Block::new(Body::Plan(steps)));
    }

    fn last_reply(&self) -> Option<String> {
        self.blocks.iter().rev().find_map(|b| match &b.body {
            Body::Reply(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            _ => None,
        })
    }

    fn set_effort(&mut self, e: Effort) {
        crate::provider::set_effort(e);
        self.status.effort = Some(e);
        self.think_change = Some(Instant::now());
        self.toast(format!("Thinking: {} · {}", e.name(), motion::feel(e).about));
    }

    /// Handles commands the screen answers itself; returns false for everything else.
    fn local(&mut self, text: &str) -> bool {
        let mut words = text.split_whitespace();
        let name = words.next().unwrap_or("");
        let arg = words.next();
        if let Some(topic) = help_shortcut(name, &self.custom)
            && let Some(body) = topic_help(topic, &self.custom)
        {
            self.push(Block::new(Body::Panel { title: format!("Help: {}", canonical_help_topic(topic)), body, mono: false }));
            return true;
        }
        match name {
            "/help" | "/?" => {
                let body = match arg {
                    None => compact_help(&self.keys),
                    Some("all") => full_help(&self.custom, &self.keys),
                    Some(topic) => match topic_help(topic, &self.custom) {
                        Some(body) => body,
                        None => {
                            self.note(Tone::Bad, format!("no help topic `{topic}`; /help lists the main commands"));
                            return true;
                        }
                    },
                };
                let title = match arg {
                    None => "Commands".into(),
                    Some("all") => "All commands".into(),
                    Some(topic) => format!("Help: {}", canonical_help_topic(topic)),
                };
                self.push(Block::new(Body::Panel { title, body, mono: matches!(arg, None | Some("all")) }));
            }
            "/tutorial" => {
                let body = include_str!("../../docs/TUTORIAL.md").to_string();
                self.push(Block::new(Body::Panel { title: "Tutorial".into(), body, mono: false }));
                self.scroll = usize::MAX / 2;
            }
            "/keys" => {
                let body = self.keys.table();
                self.push(Block::new(Body::Panel { title: "Keys".into(), body, mono: true }));
            }
            "/think" => match arg.map(Effort::parse) {
                None => {
                    let e = self.effort();
                    let levels: Vec<String> =
                        Effort::ALL.iter().map(|l| if *l == e { format!("[{}]", l.name()) } else { l.name().into() }).collect();
                    self.note(
                        Tone::Info,
                        format!("thinking: {} · {} · {} cycles", levels.join(" "), motion::feel(e).about, self.keys.label(Action::Think)),
                    );
                }
                Some(Some(e)) => self.set_effort(e),
                Some(None) => self.note(Tone::Bad, "use /think low, medium, high, xhigh or max"),
            },
            "/copy" => match self.last_reply() {
                Some(r) => {
                    osc52(&r);
                    self.toast(format!("Copied the last reply ({} characters)", r.chars().count()));
                }
                None => self.toast("No reply to copy yet"),
            },
            "/chrome" if arg.is_none() => self.cards.push_back(Card::Chrome { status: crate::browser::status(), sel: 0 }),
            "/mouse" => self.toggle_mouse(),
            "/pause" if !crate::pressure::paused() => self.toggle_pause(),
            "/resume" if crate::pressure::paused() => self.toggle_pause(),
            "/pause" => {}
            "/resume" if self.status.ecosystem != crate::ecosystem::Ecosystem::ClaudeCode => {}
            "/exit" | "/quit" | "/q" => self.quit = true,
            _ => return false,
        }
        true
    }

    fn submit(&mut self, text: String) {
        let t = text.trim().to_string();
        if t.is_empty() || self.local(&t) {
            return;
        }
        if crate::pressure::paused() {
            crate::pressure::resume();
            self.toast("Resumed");
        }
        self.scroll = 0;
        if !t.starts_with('!') {
            self.push(Block::new(Body::User(t.clone())));
        }
        let _ = self.tx.send(FromUi::Submit(t));
    }

    fn enter(&mut self) {
        if self.input.text.ends_with('\\') {
            self.input.backspace();
            self.input.insert("\n");
            return;
        }
        let text = self.input.take();
        if text.trim().is_empty() {
            return;
        }
        self.input.remember(&text);
        self.popup = None;
        if self.busy.is_some() && !self.local(text.trim()) {
            self.queue.push(text);
            return;
        }
        self.submit(text);
    }

    /// Hands the draft (or everything queued) to the agent at its next step.
    fn send_now(&mut self) {
        if self.busy.is_none() {
            self.enter();
            return;
        }
        let text = self.input.take();
        let lines: Vec<String> = if text.trim().is_empty() {
            let (cmds, plain): (Vec<String>, Vec<String>) = self.queue.drain(..).partition(|l| l.starts_with('/') || l.starts_with('!'));
            self.queue = cmds;
            plain
        } else if text.trim_start().starts_with('/') || text.trim_start().starts_with('!') {
            self.queue.push(text);
            self.toast("Commands wait for the task to finish");
            return;
        } else {
            self.input.remember(&text);
            vec![text]
        };
        if lines.is_empty() {
            return;
        }
        if let Ok(mut s) = self.steer.lock() {
            s.extend(lines.iter().cloned());
        }
        self.pending.extend(lines);
    }

    fn refresh_popup(&mut self) {
        let Some((start, tok)) = self.input.token().map(|(s, t)| (s, t.to_string())) else {
            self.popup = None;
            return;
        };
        if self.dismissed.as_deref() == Some(tok.as_str()) {
            self.popup = None;
            return;
        }
        let items: Vec<(String, String)> = if let Some(q) = tok.strip_prefix('/') {
            let builtin = COMMANDS.iter().map(|(n, d)| (n.to_string(), d.to_string()));
            builtin.chain(self.custom.iter().cloned()).filter(|(n, _)| n.starts_with(q)).map(|(n, d)| (format!("/{n}"), d)).collect()
        } else {
            let q = &tok[1..];
            let root = self.root.clone();
            let files = self.files.get_or_insert_with(|| crate::snapshot::walk(&root, &root).unwrap_or_default());
            let mut scored: Vec<(i64, &String)> = files.iter().filter_map(|f| fuzzy(q, f).map(|s| (s, f))).collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
            scored.into_iter().take(50).map(|(_, f)| (format!("@{f}"), String::new())).collect()
        };
        if items.is_empty() || (items.len() == 1 && items[0].0 == tok) {
            self.popup = None;
            return;
        }
        let sel = self.popup.as_ref().map_or(0, |p| p.sel.min(items.len() - 1));
        self.popup = Some(Popup { items, sel, start });
    }

    fn accept_popup(&mut self) -> Option<String> {
        let p = self.popup.take()?;
        let (item, _) = p.items.get(p.sel)?.clone();
        self.input.replace_token(p.start, &format!("{item} "));
        Some(item)
    }

    fn on_term(&mut self, ev: Term) {
        match ev {
            Term::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Term::Paste(s) => {
                if let Some(Card::Form { fields, at, .. }) = self.cards.front_mut() {
                    fields[*at].1.push_str(s.trim_end_matches(['\r', '\n']));
                    return;
                }
                self.input.insert(&s);
                self.refresh_popup();
            }
            Term::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => self.scroll += 3,
                MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_sub(3),
                MouseEventKind::Down(MouseButton::Left) => {
                    if let Some(&(_, i)) = self.heads.iter().find(|(row, _)| *row == m.row)
                        && self.blocks[i].foldable()
                    {
                        self.blocks[i].open = !self.blocks[i].open;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl_c = k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
        if !self.cards.is_empty() {
            self.card_key(k, ctrl_c);
            return;
        }
        if self.browse.is_some() {
            self.browse_key(k);
            return;
        }
        if ctrl_c {
            if let Some(b) = &self.busy {
                b.cancel.fire();
            } else if !self.input.is_empty() {
                self.input.take();
                self.popup = None;
            } else if self.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                self.quit = true;
            } else {
                self.quit_armed = Some(Instant::now());
                self.toast("Press ctrl+c again to quit");
            }
            return;
        }
        if self.popup.is_some() {
            match k.code {
                KeyCode::Up => {
                    if let Some(p) = &mut self.popup {
                        p.sel = p.sel.checked_sub(1).unwrap_or(p.items.len() - 1);
                    }
                    return;
                }
                KeyCode::Down => {
                    if let Some(p) = &mut self.popup {
                        p.sel = (p.sel + 1) % p.items.len();
                    }
                    return;
                }
                KeyCode::Tab => {
                    self.accept_popup();
                    self.refresh_popup();
                    return;
                }
                KeyCode::Enter if k.modifiers.is_empty() => {
                    if let Some(item) = self.accept_popup()
                        && item.starts_with('/')
                    {
                        let needs_arg = COMMANDS.iter().find(|(n, _)| format!("/{n}") == item).is_some_and(|(_, d)| {
                            let args = d.split_once("  ").map_or("", |x| x.0);
                            args.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        });
                        if !needs_arg {
                            self.enter();
                        }
                    }
                    return;
                }
                KeyCode::Esc => {
                    self.dismissed = self.input.token().map(|(_, t)| t.to_string());
                    self.popup = None;
                    return;
                }
                _ => {}
            }
        }
        let km = &self.keys;
        if km.is(Action::Interrupt, &k) {
            if let Some(b) = &self.busy {
                b.cancel.fire();
            }
            return;
        }
        if km.is(Action::Quit, &k) && self.input.is_empty() {
            self.quit = true;
            return;
        }
        if km.is(Action::SendNow, &k) {
            self.send_now();
            return;
        }
        if km.is(Action::Newline, &k) {
            self.input.insert("\n");
            return;
        }
        if km.is(Action::Submit, &k) {
            self.enter();
            return;
        }
        if km.is(Action::Browse, &k) {
            if !self.blocks.is_empty() {
                let last = self.blocks.iter().rposition(Block::foldable).unwrap_or(self.blocks.len() - 1);
                self.browse = Some(last);
            }
            return;
        }
        if km.is(Action::Panel, &k) {
            let shown = self.panel_shown(crossterm::terminal::size().map_or(80, |s| s.0));
            self.panel = Some(!shown);
            return;
        }
        if km.is(Action::Think, &k) {
            let next = self.effort().next();
            self.set_effort(next);
            return;
        }
        if km.is(Action::Mode, &k) {
            let _ = self.tx.send(FromUi::Submit("/mode next".into()));
            return;
        }
        if km.is(Action::Copy, &k) {
            self.local("/copy");
            return;
        }
        if km.is(Action::Pause, &k) {
            self.toggle_pause();
            return;
        }
        if km.is(Action::Mouse, &k) {
            self.toggle_mouse();
            return;
        }
        if km.is(Action::ScrollUp, &k) {
            self.scroll += 10;
            return;
        }
        if km.is(Action::ScrollDown, &k) {
            self.scroll = self.scroll.saturating_sub(10);
            return;
        }
        if km.is(Action::Top, &k) {
            self.scroll = usize::MAX / 2;
            return;
        }
        if km.is(Action::Bottom, &k) {
            self.scroll = 0;
            return;
        }
        if km.is(Action::Redraw, &k) {
            self.clear = true;
            return;
        }
        if k.code == KeyCode::Up && self.input.is_empty() && self.busy.is_some() && !self.queue.is_empty() {
            // Pull the last queued message back for editing.
            if let Some(q) = self.queue.pop() {
                self.input.set(&q);
            }
            return;
        }
        self.edit_key(k);
    }

    fn edit_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let i = &mut self.input;
        match k.code {
            KeyCode::Char('a') if ctrl => i.home(),
            KeyCode::Char('e') if ctrl => i.end(),
            KeyCode::Char('w') if ctrl => i.kill_word(),
            KeyCode::Char('u') if ctrl => i.kill_to_start(),
            KeyCode::Char('k') if ctrl => i.kill_to_end(),
            KeyCode::Char('h') if ctrl => i.backspace(),
            KeyCode::Char('f') if ctrl => i.right(),
            KeyCode::Char('p') if ctrl => drop(i.recall(true)),
            KeyCode::Char('n') if ctrl => drop(i.recall(false)),
            KeyCode::Char('b') if alt => i.word_left(),
            KeyCode::Char('f') if alt => i.word_right(),
            KeyCode::Char(c) if !ctrl => {
                let mut buf = [0u8; 4];
                i.insert(c.encode_utf8(&mut buf));
            }
            KeyCode::Backspace if ctrl || alt => i.kill_word(),
            KeyCode::Backspace => i.backspace(),
            KeyCode::Delete => i.delete(),
            KeyCode::Left if ctrl || alt => i.word_left(),
            KeyCode::Right if ctrl || alt => i.word_right(),
            KeyCode::Left => i.left(),
            KeyCode::Right => i.right(),
            KeyCode::Home => i.home(),
            KeyCode::End => i.end(),
            KeyCode::Up => {
                if !i.vertical(false) {
                    i.recall(true);
                }
            }
            KeyCode::Down if !i.vertical(true) => {
                i.recall(false);
            }
            _ => {}
        }
        self.dismissed = None;
        self.refresh_popup();
        self.related_due = Some(Instant::now() + Duration::from_millis(350));
    }

    fn card_key(&mut self, k: KeyEvent, ctrl_c: bool) {
        if ctrl_c && let Some(b) = &self.busy {
            b.cancel.fire();
        }
        if matches!(self.cards.front(), Some(Card::Confirm { .. })) {
            if self.keys.is(Action::ScrollUp, &k) {
                self.scroll += 10;
                return;
            }
            if self.keys.is(Action::ScrollDown, &k) {
                self.scroll = self.scroll.saturating_sub(10);
                return;
            }
            if self.keys.is(Action::Top, &k) {
                self.scroll = usize::MAX / 2;
                return;
            }
            if self.keys.is(Action::Bottom, &k) {
                self.scroll = 0;
                return;
            }
        }
        let act = match self.cards.front_mut() {
            None => CardAct::Keep,
            Some(Card::Approve { feedback, .. }) if *feedback => match k.code {
                KeyCode::Enter => CardAct::Answer(Answer::Approve(Approval::Deny(self.input.take()))),
                KeyCode::Esc => {
                    *feedback = false;
                    CardAct::Keep
                }
                _ if ctrl_c => CardAct::Answer(Answer::Approve(Approval::Deny("the user interrupted".into()))),
                _ => CardAct::Edit,
            },
            Some(Card::Approve { feedback, .. }) => match k.code {
                _ if ctrl_c => CardAct::Answer(Answer::Approve(Approval::Deny("the user interrupted".into()))),
                KeyCode::Char('y') | KeyCode::Enter => CardAct::Answer(Answer::Approve(Approval::Once)),
                KeyCode::Char('a') => CardAct::Answer(Answer::Approve(Approval::Always)),
                KeyCode::Char('n') | KeyCode::Esc => CardAct::Answer(Answer::Approve(Approval::Deny(String::new()))),
                KeyCode::Char('e') => {
                    *feedback = true;
                    CardAct::Keep
                }
                _ => CardAct::Keep,
            },
            Some(Card::Questions { list, at, sel, marks, answers, .. }) => {
                let q = &list[*at];
                let n = q.options.len();
                let mut chosen: Option<String> = None;
                let mut act = CardAct::Keep;
                match k.code {
                    _ if ctrl_c => act = CardAct::Answer(Answer::Questions(None)),
                    KeyCode::Up if n > 0 => *sel = sel.checked_sub(1).unwrap_or(n - 1),
                    KeyCode::Down if n > 0 => *sel = (*sel + 1) % n,
                    KeyCode::Char(' ') if q.multiple && n > 0 && self.input.is_empty() => marks[*sel] = !marks[*sel],
                    KeyCode::Char(c) if c.is_ascii_digit() && self.input.is_empty() && c != '0' => {
                        let k = c as usize - '1' as usize;
                        if k < n {
                            if q.multiple {
                                marks[k] = !marks[k];
                            } else {
                                chosen = Some(q.options[k].clone());
                            }
                        }
                    }
                    KeyCode::Enter => {
                        let typed = self.input.take();
                        chosen = Some(if !typed.trim().is_empty() {
                            typed.trim().to_string()
                        } else if q.multiple && marks.iter().any(|m| *m) {
                            q.options.iter().zip(marks.iter()).filter(|(_, m)| **m).map(|(o, _)| o.as_str()).collect::<Vec<_>>().join(", ")
                        } else {
                            q.options.get(*sel).cloned().unwrap_or_default()
                        });
                    }
                    KeyCode::Esc => chosen = Some(String::new()),
                    _ => act = CardAct::Edit,
                }
                if let Some(a) = chosen {
                    answers.push(a);
                    *at += 1;
                    *sel = 0;
                    if *at == list.len() {
                        act = CardAct::Answer(Answer::Questions(Some(answers.clone())));
                    } else {
                        *marks = vec![false; list[*at].options.len()];
                    }
                }
                act
            }
            Some(Card::Confirm { .. }) => match k.code {
                KeyCode::Char('y') | KeyCode::Enter => CardAct::Answer(Answer::Confirm(true)),
                KeyCode::Char('n') | KeyCode::Esc => CardAct::Answer(Answer::Confirm(false)),
                _ if ctrl_c => CardAct::Answer(Answer::Confirm(false)),
                _ => CardAct::Keep,
            },
            Some(Card::Chrome { sel, .. }) => match k.code {
                KeyCode::Up => {
                    *sel = sel.checked_sub(1).unwrap_or(CHROME_MENU.len() - 1);
                    CardAct::Keep
                }
                KeyCode::Down => {
                    *sel = (*sel + 1) % CHROME_MENU.len();
                    CardAct::Keep
                }
                KeyCode::Char(c) if ('1'..='6').contains(&c) => {
                    *sel = c as usize - '1' as usize;
                    CardAct::Chrome(*sel)
                }
                KeyCode::Enter => CardAct::Chrome(*sel),
                KeyCode::Esc | KeyCode::Char('q') => CardAct::Answer(Answer::Confirm(false)),
                _ => CardAct::Keep,
            },
            Some(Card::Logins { list, sel }) => match k.code {
                KeyCode::Up => {
                    *sel = sel.checked_sub(1).unwrap_or(list.len().max(1) - 1);
                    CardAct::Keep
                }
                KeyCode::Down => {
                    *sel = (*sel + 1) % list.len().max(1);
                    CardAct::Keep
                }
                KeyCode::Enter => {
                    let i = *sel;
                    match crate::browser::vault::remove(i) {
                        Ok(gone) => self.toast(format!("Removed the login for {}", gone.site)),
                        Err(e) => self.toast(format!("{e:#}")),
                    }
                    CardAct::Answer(Answer::Confirm(false))
                }
                KeyCode::Esc => CardAct::Answer(Answer::Confirm(false)),
                _ => CardAct::Keep,
            },
            Some(Card::Form { fields, at, .. }) => {
                let last = fields.len().saturating_sub(1);
                match k.code {
                    KeyCode::Esc => CardAct::Answer(Answer::Confirm(false)),
                    KeyCode::Tab | KeyCode::Down => {
                        *at = (*at + 1).min(last);
                        CardAct::Keep
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        *at = at.saturating_sub(1);
                        CardAct::Keep
                    }
                    KeyCode::Enter if *at < last => {
                        *at += 1;
                        CardAct::Keep
                    }
                    KeyCode::Enter => {
                        let v: Vec<String> = fields.iter().map(|f| f.1.clone()).collect();
                        match crate::browser::vault::add(&v[0], &v[1], &v[2]) {
                            Ok(()) => {
                                crate::redact::hide(&v[2]);
                                self.toast(format!("Saved the login for {}", v[0].trim()));
                                CardAct::Answer(Answer::Confirm(true))
                            }
                            Err(e) => {
                                self.toast(format!("{e:#}"));
                                CardAct::Keep
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        fields[*at].1.pop();
                        CardAct::Keep
                    }
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                        fields[*at].1.push(c);
                        CardAct::Keep
                    }
                    _ => CardAct::Keep,
                }
            }
            Some(Card::Habit(h)) => match k.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    let saved = crate::config::config_dir().map(|d| crate::memory::Memory::new(&d).add(&h.kind, &h.text));
                    let note = match saved {
                        Some(Ok(_)) => format!("Remembered: {}", h.text),
                        Some(Err(e)) => format!("{e:#}"),
                        None => "No config directory to remember it in".to_string(),
                    };
                    self.toast = Some((note, Instant::now()));
                    CardAct::Answer(Answer::Confirm(true))
                }
                KeyCode::Char('n') | KeyCode::Esc => CardAct::Answer(Answer::Confirm(false)),
                _ => CardAct::Keep,
            },
            Some(Card::Strain { .. }) => match k.code {
                KeyCode::Char('p') | KeyCode::Enter => {
                    crate::pressure::pause();
                    self.toast(format!("Paused · {} resumes", self.keys.label(Action::Pause)));
                    CardAct::Answer(Answer::Confirm(true))
                }
                KeyCode::Char('i') => {
                    self.strain_off = true;
                    CardAct::Answer(Answer::Confirm(false))
                }
                KeyCode::Char('c') | KeyCode::Esc => {
                    self.strain_quiet = Some(Instant::now() + Duration::from_secs(600));
                    self.strained = 0;
                    CardAct::Answer(Answer::Confirm(false))
                }
                _ => CardAct::Keep,
            },
            Some(Card::Pick { options, sel, .. }) => {
                let n = options.len().max(1);
                match k.code {
                    KeyCode::Up => {
                        *sel = sel.checked_sub(1).unwrap_or(n - 1);
                        CardAct::Keep
                    }
                    KeyCode::Down => {
                        *sel = (*sel + 1) % n;
                        CardAct::Keep
                    }
                    KeyCode::Enter => CardAct::Answer(Answer::Pick(Some(*sel))),
                    KeyCode::Char(c) if c.is_ascii_digit() && c != '0' && (c as usize - '1' as usize) < options.len() => {
                        CardAct::Answer(Answer::Pick(Some(c as usize - '1' as usize)))
                    }
                    KeyCode::Esc => CardAct::Answer(Answer::Pick(None)),
                    _ if ctrl_c => CardAct::Answer(Answer::Pick(None)),
                    _ => CardAct::Keep,
                }
            }
        };
        match act {
            CardAct::Keep => {}
            CardAct::Edit => self.edit_key(k),
            CardAct::Chrome(choice) => {
                self.cards.pop_front();
                self.chrome(choice);
            }
            CardAct::Answer(a) => {
                if let Some(card) = self.cards.pop_front() {
                    card.answer(a);
                }
                self.popup = None;
            }
        }
    }

    fn browse_key(&mut self, k: KeyEvent) {
        let Some(sel) = self.browse else { return };
        let last = self.blocks.len().saturating_sub(1);
        let b = &mut self.blocks[sel.min(last)];
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.browse = Some(sel.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.browse = Some((sel + 1).min(last)),
            KeyCode::Home | KeyCode::Char('g') => self.browse = Some(0),
            KeyCode::End | KeyCode::Char('G') => self.browse = Some(last),
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Tab if b.foldable() => b.open = !b.open,
            KeyCode::Right | KeyCode::Char('l') if b.foldable() => b.open = true,
            KeyCode::Left | KeyCode::Char('h') if b.foldable() => b.open = false,
            KeyCode::Char('a') => self.blocks.iter_mut().filter(|b| b.foldable()).for_each(|b| b.open = true),
            KeyCode::Char('z') => self.blocks.iter_mut().filter(|b| b.foldable()).for_each(|b| b.open = false),
            KeyCode::Char('y') | KeyCode::Char('c') => {
                let text = b.copy_text();
                osc52(&text);
                self.toast(format!("Copied {} characters", text.chars().count()));
            }
            _ if self.keys.is(Action::Browse, &k) => self.browse = None,
            KeyCode::Esc | KeyCode::Char('q') => self.browse = None,
            _ => {}
        }
    }

    fn panel_shown(&self, cols: u16) -> bool {
        self.panel.unwrap_or(cols >= 120 && self.task.as_ref().is_some_and(|t| !t.request.is_empty()))
    }

    // ---- drawing ----

    fn sync_title(&mut self) {
        let live = self.task.as_ref().and_then(|t| t.request.lines().next().map(str::trim)).filter(|s| !s.is_empty());
        let label = live.unwrap_or(self.status.topic.trim());
        let title = tab_title(&self.status.id, label);
        if self.shown_title.as_deref() == Some(title.as_str()) {
            return;
        }
        let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(&title));
        self.shown_title = Some(title);
    }

    fn draw(&mut self, f: &mut Frame) {
        self.sync_title();
        let area = f.area();
        if self.toast.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(3200)) {
            self.toast = None;
        }
        if self.think_change.is_some_and(|t| t.elapsed() > Duration::from_millis(1600)) {
            self.think_change = None;
        }
        let p = self.p;
        let w = area.width as usize;
        let chips = self.chips(w);
        let busy = self.busy.is_some();
        let card = self.cards.front().map(|c| self.card_lines(c, w.saturating_sub(6)));
        let show_input = self.cards.front().is_none_or(Card::takes_text);
        let input_cols = w.saturating_sub(6).max(4);
        let (rows, cursor) = self.input.layout(input_cols);
        let in_h = if show_input { rows.len().clamp(1, 8) as u16 + 2 } else { 0 };
        let card_h = card.as_ref().map_or(0, |c| c.len() as u16 + 2);
        let bottom = chips.len() as u16 + u16::from(busy) + card_h + in_h + 1;
        let [top, rest] = Layout::vertical([Constraint::Min(3), Constraint::Length(bottom)]).areas(area);
        let [chip_a, busy_a, card_a, input_a, foot_a] = Layout::vertical([
            Constraint::Length(chips.len() as u16),
            Constraint::Length(u16::from(busy)),
            Constraint::Length(card_h),
            Constraint::Length(in_h),
            Constraint::Length(1),
        ])
        .areas(rest);

        let (main, side) = if self.panel_shown(area.width) {
            let [m, s] = Layout::horizontal([Constraint::Min(30), Constraint::Length(36)]).areas(top);
            (m, Some(s))
        } else {
            (top, None)
        };
        if self.blocks.is_empty() {
            self.draw_welcome(f, main);
        } else {
            self.draw_transcript(f, main);
        }
        if let Some(s) = side {
            self.draw_panel(f, s);
        }
        f.render_widget(Paragraph::new(chips), chip_a);
        if busy {
            f.render_widget(Paragraph::new(self.busy_line(w)), busy_a);
        }
        if let (Some(lines), Some(c)) = (card, self.cards.front()) {
            let (title, color) = match c {
                Card::Approve { tool, .. } => (format!(" Eviq wants to run {tool} "), p.warn),
                Card::Questions { list, at, .. } => (format!(" Eviq asks ({}/{}) ", at + 1, list.len()), p.accent),
                Card::Confirm { title, .. } => (format!(" {title} "), p.warn),
                Card::Pick { .. } => (" Choose ".to_string(), p.accent),
                Card::Strain { .. } => (" Your device is running into performance problems ".to_string(), p.warn),
                Card::Chrome { .. } => (" Eviq's browser ".to_string(), p.accent),
                Card::Habit(_) => (" Eviq noticed something ".to_string(), p.accent),
                Card::Logins { .. } => (" Remove a saved login ".to_string(), p.warn),
                Card::Form { title, .. } => (format!(" {title} "), p.accent),
            };
            let border = Border::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(p.fg(color))
                .padding(ratatui::widgets::Padding::horizontal(1))
                .title(Span::styled(title, p.bold(color)));
            f.render_widget(Paragraph::new(lines).block(border), card_a);
        }
        if show_input {
            self.draw_input(f, input_a, &rows, cursor);
        }
        f.render_widget(Paragraph::new(self.footer(w)), foot_a);
        if let Some(pop) = &self.popup
            && show_input
        {
            let h = pop.items.len().min(8) as u16 + 2;
            let pw = (area.width.saturating_sub(4)).min(76);
            let y = input_a.y.saturating_sub(h);
            let r = Rect { x: input_a.x + 1, y, width: pw, height: h.min(input_a.y) };
            let first = pop.sel.saturating_sub(7);
            let lines: Vec<Line> = pop
                .items
                .iter()
                .enumerate()
                .skip(first)
                .take(8)
                .map(|(i, (name, about))| {
                    let on = i == pop.sel;
                    let mark = if on { Span::styled("› ", p.bold(p.accent)) } else { Span::raw("  ") };
                    let name_style = if on { p.bold(p.accent) } else { Style::new() };
                    let room = (pw as usize).saturating_sub(width(name) + 8);
                    Line::from(vec![
                        mark,
                        Span::styled(name.clone(), name_style),
                        Span::styled(format!("  {}", truncate(about, room)), p.faint()),
                    ])
                })
                .collect();
            f.render_widget(Clear, r);
            f.render_widget(
                Paragraph::new(lines)
                    .block(Border::default().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(p.faint())),
                r,
            );
        }
    }

    fn chips(&self, w: usize) -> Vec<Line<'static>> {
        let p = self.p;
        let mut out = Vec::new();
        let items = self.pending.iter().map(|t| (true, t)).chain(self.queue.iter().map(|t| (false, t)));
        let total = self.pending.len() + self.queue.len();
        for (now, t) in items.take(3) {
            let (label, style) = if now { ("↳ after this step  ", p.fg(p.accent)) } else { ("⏸ queued  ", p.faint()) };
            let first_line = t.lines().next().unwrap_or("");
            out.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(label, style),
                Span::styled(truncate(first_line, w.saturating_sub(24)), p.muted()),
            ]));
        }
        if total > 3 {
            out.push(Line::from(Span::styled(format!("  … and {} more", total - 3), p.faint())));
        }
        if !self.related.is_empty() && !self.input.is_empty() && self.cards.is_empty() {
            let list = truncate(&self.related.join("  "), w.saturating_sub(16));
            out.push(Line::from(vec![Span::styled("  ↳ related  ", p.faint()), Span::styled(list, p.fg(p.read))]));
        }
        if crate::pressure::paused() && self.busy.is_none() {
            let hint = format!("  ⏸ Eviq is paused · {} or a new message resumes", self.keys.label(Action::Pause));
            out.push(Line::from(Span::styled(hint, p.fg(p.warn))));
        }
        out
    }

    fn busy_line(&self, w: usize) -> Line<'static> {
        let p = self.p;
        let Some(b) = &self.busy else { return Line::default() };
        if crate::pressure::paused() {
            return Line::from(vec![
                Span::styled("  ⏸ Paused", p.bold(p.warn)),
                Span::styled(format!(" · commands frozen · {} resumes", self.keys.label(Action::Pause)), p.faint()),
            ]);
        }
        let ms = self.ms();
        let e = self.effort();
        let mut spans = vec![Span::raw("  "), motion::spinner(e, ms, p), Span::raw(" ")];
        // While the model thinks, each level says it in its own words.
        let verb = if b.verb == "Thinking" { motion::feel(e).verb } else { b.verb.trim() };
        let verb = truncate(verb, w.saturating_sub(48).max(12));
        spans.extend(motion::shimmer(&verb, ms, e, p));
        let mut info = format!("  {}", block::duration(b.since.elapsed().as_secs_f32()));
        if b.streamed > 400 {
            info.push_str(&format!(" · ↓ {:.1}k tokens", b.streamed as f32 / 4000.0));
        }
        spans.push(Span::styled(info, p.faint()));
        let hint = format!("{} stop · ⏎ queue · {} send now", self.keys.label(Action::Interrupt), self.keys.label(Action::SendNow));
        let used: usize = spans.iter().map(|s| width(&s.content)).sum();
        if used + width(&hint) + 2 < w {
            spans.push(Span::raw(" ".repeat(w - used - width(&hint) - 1)));
            spans.push(Span::styled(hint, p.faint()));
        }
        Line::from(spans)
    }

    fn card_lines(&self, c: &Card, cols: usize) -> Vec<Line<'static>> {
        let p = self.p;
        let key = |k: &str| Span::styled(format!("[{k}]"), p.bold(p.accent));
        let mut out = Vec::new();
        match c {
            Card::Approve { tool, title, detail, hint, feedback, .. } => {
                if tool == "shell" {
                    for (i, l) in detail.lines().take(12).enumerate() {
                        let lead = if i == 0 { "$ " } else { "  " };
                        let text = [Span::styled(l.to_string(), Style::new().add_modifier(Modifier::BOLD))];
                        out.extend(wrap(&text, cols, &[Span::styled(lead, p.faint())], &[Span::raw("  ")]));
                    }
                } else {
                    let head = [Span::styled(title.clone(), Style::new().add_modifier(Modifier::BOLD))];
                    out.extend(wrap(&head, cols, &[], &[Span::raw("  ")]));
                    for l in detail.lines().take(30) {
                        let style = if l.starts_with('+') {
                            p.fg(p.write)
                        } else if l.starts_with('-') {
                            p.fg(p.err)
                        } else {
                            p.muted()
                        };
                        out.extend(super::text::hard_wrap(l, style, cols, &[Span::raw("  ")], &[Span::raw("    ")]));
                    }
                }
                if *feedback {
                    out.push(Line::from(Span::styled("Type what Eviq should do instead and press Enter · Esc goes back", p.muted())));
                } else {
                    out.push(Line::from(vec![
                        key("y"),
                        Span::raw(" yes   "),
                        key("a"),
                        Span::raw(format!(" {hint}   ")),
                        key("n"),
                        Span::raw(" no   "),
                        key("e"),
                        Span::raw(" no, and say what to do instead"),
                    ]));
                }
            }
            Card::Questions { list, at, sel, marks, .. } => {
                let q = &list[*at];
                out.extend(wrap(&[Span::styled(q.question.clone(), Style::new().add_modifier(Modifier::BOLD))], cols, &[], &[]));
                for (i, o) in q.options.iter().enumerate() {
                    let on = i == *sel;
                    let mark = if q.multiple { if marks.get(i).copied().unwrap_or(false) { "[x] " } else { "[ ] " } } else { "" };
                    let lead = Span::styled(if on { "› " } else { "  " }, p.bold(p.accent));
                    let style = if on { p.bold(p.accent) } else { Style::new() };
                    out.extend(wrap(&[Span::styled(format!("{}. {mark}{o}", i + 1), style)], cols, &[lead], &[Span::raw("     ")]));
                }
                let how = match (q.options.is_empty(), q.multiple) {
                    (true, _) => "type an answer below · enter sends · esc skips",
                    (false, false) => "↑↓ or a number picks · enter confirms · or type your own answer · esc skips",
                    (false, true) => "space or numbers toggle · enter confirms · or type your own answer · esc skips",
                };
                out.push(Line::from(Span::styled(how, p.faint())));
            }
            Card::Confirm { body, .. } => {
                for l in body.lines() {
                    out.extend(wrap(&[Span::raw(l.to_string())], cols, &[], &[]));
                }
                out.push(Line::from(vec![key("y"), Span::raw(" yes   "), key("n"), Span::raw(" no")]));
            }
            Card::Chrome { status, sel } => {
                for l in status.lines() {
                    out.extend(wrap(&[Span::styled(l.to_string(), p.muted())], cols, &[], &[Span::raw("  ")]));
                }
                for (i, o) in CHROME_MENU.iter().enumerate() {
                    let on = i == *sel;
                    let lead = Span::styled(if on { "› " } else { "  " }, p.bold(p.accent));
                    let style = if on { p.bold(p.accent) } else { Style::new() };
                    out.push(Line::from(vec![lead, Span::styled(format!("{}. {o}", i + 1), style)]));
                }
                out.push(Line::from(Span::styled("↑↓ or a number picks · enter runs · esc closes", p.faint())));
            }
            Card::Logins { list, sel } => {
                for (i, o) in list.iter().enumerate() {
                    let on = i == *sel;
                    let lead = Span::styled(if on { "› " } else { "  " }, p.bold(p.accent));
                    out.push(Line::from(vec![lead, Span::styled(o.clone(), if on { p.bold(p.accent) } else { Style::new() })]));
                }
                out.push(Line::from(Span::styled("↑↓ picks · enter removes · esc cancels", p.faint())));
            }
            Card::Form { fields, at, .. } => {
                for (i, (label, value, secret)) in fields.iter().enumerate() {
                    let on = i == *at;
                    let shown = if *secret { "•".repeat(value.chars().count()) } else { value.clone() };
                    let cursor = if on { "▏" } else { "" };
                    out.push(Line::from(vec![
                        Span::styled(if on { "› " } else { "  " }, p.bold(p.accent)),
                        Span::styled(format!("{label:<10} "), if on { p.bold(p.accent) } else { p.muted() }),
                        Span::raw(format!("{shown}{cursor}")),
                    ]));
                }
                out.extend(wrap(
                    &[Span::styled(
                        "The password stays on this machine and is never shown to the model. tab next · enter saves on the last field · esc cancels",
                        p.faint(),
                    )],
                    cols,
                    &[],
                    &[],
                ));
            }
            Card::Habit(h) => {
                let what = match h.kind.as_str() {
                    "like" => "You like",
                    "dislike" => "You dislike",
                    "fact" => "About you",
                    _ => "Your habit",
                };
                out.extend(wrap(&[Span::styled(format!("{what}: {}", h.text), Style::new().add_modifier(Modifier::BOLD))], cols, &[], &[]));
                out.extend(wrap(&[Span::styled(format!("Because you wrote “{}”", h.evidence), p.muted())], cols, &[], &[]));
                out.push(Line::from(vec![key("y"), Span::raw(" remember it   "), key("n"), Span::raw(" no")]));
            }
            Card::Strain { reason } => {
                let mut first = reason.clone();
                if let Some(c) = first.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                out.extend(wrap(&[Span::styled(format!("{first}."), Style::new().add_modifier(Modifier::BOLD))], cols, &[], &[]));
                out.extend(wrap(
                    &[Span::styled("Pause Eviq for now? Its commands freeze and nothing is lost; resume whenever you like.", p.muted())],
                    cols,
                    &[],
                    &[],
                ));
                out.push(Line::from(vec![
                    key("p"),
                    Span::raw(" pause   "),
                    key("c"),
                    Span::raw(" continue   "),
                    key("i"),
                    Span::raw(" don't ask again this session"),
                ]));
            }
            Card::Pick { title, options, sel, .. } => {
                out.extend(wrap(&[Span::styled(title.clone(), Style::new().add_modifier(Modifier::BOLD))], cols, &[], &[]));
                for (i, o) in options.iter().enumerate() {
                    let on = i == *sel;
                    let lead = Span::styled(if on { "› " } else { "  " }, p.bold(p.accent));
                    let style = if on { p.bold(p.accent) } else { Style::new() };
                    out.extend(wrap(&[Span::styled(format!("{}. {o}", i + 1), style)], cols, &[lead], &[Span::raw("     ")]));
                }
                out.push(Line::from(Span::styled("↑↓ or a number picks · enter adopts · esc discards all", p.faint())));
            }
        }
        out
    }

    fn draw_input(&self, f: &mut Frame, area: Rect, rows: &[String], cursor: (usize, usize)) {
        let p = self.p;
        let progress = self.think_change.map(|t| (t.elapsed().as_millis() as f32 / 700.0).min(1.0));
        let mut meter = vec![Span::raw(" ")];
        meter.extend(motion::meter(self.effort(), progress, p));
        meter.push(Span::raw(" "));
        let color = if self.busy.is_some() || !self.cards.is_empty() { p.faint } else { p.accent };
        let border = Border::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(p.fg(color))
            .title_top(Line::from(meter).right_aligned());
        let inner = border.inner(area);
        f.render_widget(border, area);
        let visible = inner.height as usize;
        let skip = cursor.0.saturating_sub(visible.saturating_sub(1));
        let mut lines: Vec<Line> = Vec::new();
        if self.input.is_empty() {
            let hint = if let Some(Card::Questions { .. }) = self.cards.front() {
                "type your own answer, or pick an option above"
            } else if self.busy.is_some() {
                "type to queue a message · ctrl+s hands it over after this step"
            } else {
                "ask Eviq anything · / commands · @ files · ! shell"
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", theme::PROMPT), p.bold(p.accent)),
                Span::styled(hint.to_string(), p.faint()),
            ]));
        } else {
            for (i, r) in rows.iter().enumerate().skip(skip).take(visible) {
                let lead = if i == 0 { Span::styled(format!("{} ", theme::PROMPT), p.bold(p.accent)) } else { Span::raw("  ") };
                lines.push(Line::from(vec![lead, Span::raw(r.clone())]));
            }
        }
        f.render_widget(Paragraph::new(lines), inner);
        let (row, col) = cursor;
        let y = inner.y + (row - skip) as u16;
        let x = inner.x + 2 + col as u16;
        if y < inner.y + inner.height {
            f.set_cursor_position((x.min(inner.x + inner.width.saturating_sub(1)), y));
        }
    }

    fn footer(&self, w: usize) -> Line<'static> {
        let p = self.p;
        let s = &self.status;
        let mode_color = match s.mode.as_str() {
            "plan" => p.read,
            "go" | "auto" => p.ok,
            "full" => p.err,
            "guarded" => p.accent,
            _ => p.muted,
        };
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(s.mode_label.map_or_else(|| s.mode.clone(), str::to_owned), p.bold(mode_color)),
            Span::styled(format!("  {}", s.model), p.muted()),
        ];
        let (used, budget) = s.context;
        let ctx = match (used.saturating_mul(100)).checked_div(budget) {
            None => "  ctx —".to_string(),
            Some(pct) => {
                let approx = |n: usize| if n >= 1000 { format!("{}k", n / 1000) } else { n.to_string() };
                format!("  ctx {}% {}/{}", pct.min(100), approx(used), approx(budget))
            }
        };
        spans.push(Span::styled(ctx, p.faint()));
        if s.computer {
            spans.push(Span::styled("  isolated desktop on", p.fg(p.warn)));
        }
        if s.watching {
            spans.push(Span::styled("  watching", p.faint()));
        }
        if let Some(name) = &s.name {
            spans.push(Span::styled(format!("  {name}"), p.faint()));
        }
        let right = match &self.toast {
            Some((t, _)) => Span::styled(t.clone(), p.fg(p.accent)),
            None if self.browse.is_some() => Span::styled("↑↓ move · enter fold · a open all · z close all · y copy · esc done", p.faint()),
            None => Span::styled(
                format!(
                    "{} fold · {} panel · {} think · {} select · /help",
                    self.keys.label(Action::Browse),
                    self.keys.label(Action::Panel),
                    self.keys.label(Action::Think),
                    self.keys.label(Action::Mouse)
                ),
                p.faint(),
            ),
        };
        let used_w: usize = spans.iter().map(|x| width(&x.content)).sum();
        let rw = width(&right.content);
        if used_w + rw + 2 <= w {
            spans.push(Span::raw(" ".repeat(w - used_w - rw - 1)));
            spans.push(right);
        }
        Line::from(spans)
    }

    fn draw_welcome(&mut self, f: &mut Frame, area: Rect) {
        let p = self.p;
        let mut lines = vec![
            Line::from(Span::styled("Eviq", p.bold(p.accent))).centered(),
            Line::default(),
            Line::from(Span::styled("What should we work on?", Style::new().add_modifier(Modifier::BOLD))).centered(),
            Line::default(),
        ];
        let k = |key: &str, what: &str| vec![Span::styled(key.to_string(), p.fg(p.accent)), Span::styled(format!(" {what}   "), p.faint())];
        let mut tips = Vec::new();
        tips.extend(k("/", "commands"));
        tips.extend(k("@", "files"));
        tips.extend(k("!", "shell"));
        tips.extend(k(&self.keys.label(Action::Think), "thinking"));
        tips.extend(k(&self.keys.label(Action::Mode), "mode"));
        tips.extend(k("/tutorial", "tour"));
        lines.push(Line::from(tips).centered());
        lines.push(Line::default());
        let home = dirs::home_dir().map(|h| h.display().to_string()).unwrap_or_default();
        let root = match self.status.root.strip_prefix(&home) {
            Some(r) if !home.is_empty() => format!("~{r}"),
            _ => self.status.root.clone(),
        };
        lines.push(Line::from(Span::styled(format!("{root} · {}", self.status.model), p.faint())).centered());
        let h = lines.len() as u16;
        let y = area.y + area.height.saturating_sub(h) / 2;
        f.render_widget(Paragraph::new(lines), Rect { x: area.x, y, width: area.width, height: h.min(area.height) });
        self.heads.clear();
    }

    fn draw_transcript(&mut self, f: &mut Frame, area: Rect) {
        let p = self.p;
        let ms = self.ms();
        let cols = area.width.saturating_sub(3) as usize;
        let height = area.height as usize;
        // Line offset of each block's first line, with gaps between unrelated blocks.
        let mut starts = Vec::with_capacity(self.blocks.len());
        let mut total = 0usize;
        for i in 0..self.blocks.len() {
            if i > 0 && !(compact(&self.blocks[i - 1].body) && compact(&self.blocks[i].body)) {
                total += 1;
            }
            starts.push(total);
            total += self.blocks[i].lines(cols, ms, p).len();
        }
        if self.scroll > 0 && total > self.last_total {
            self.scroll += total - self.last_total;
        }
        self.last_total = total;
        let max_scroll = total.saturating_sub(height);
        self.scroll = self.scroll.min(max_scroll);
        let mut top = total.saturating_sub(height + self.scroll);
        if let Some(sel) = self.browse {
            let sel = sel.min(self.blocks.len() - 1);
            let s = starts[sel];
            if s < top || s >= top + height {
                top = s.saturating_sub(height / 3).min(max_scroll);
                self.scroll = total.saturating_sub(height + top);
            }
        }
        let mut lines: Vec<Line> = Vec::with_capacity(height);
        self.heads.clear();
        for i in 0..self.blocks.len() {
            let s = starts[i];
            let gap = i > 0 && s > starts[i - 1] + self.blocks[i - 1].lines(cols, ms, p).len();
            let selected = self.browse == Some(i);
            let block_lines = self.blocks[i].lines(cols, ms, p);
            if s + block_lines.len() <= top || s > top + height {
                continue;
            }
            if gap && s > top && s - 1 < top + height && lines.len() < height {
                lines.push(Line::default());
            }
            for (k, l) in block_lines.iter().enumerate() {
                let y = s + k;
                if y < top || y >= top + height {
                    continue;
                }
                if k == 0 {
                    self.heads.push((area.y + (y - top) as u16, i));
                }
                let mark = if selected { Span::styled("▌ ", p.fg(p.accent)) } else { Span::raw("  ") };
                let mut spans = vec![mark];
                spans.extend(l.spans.iter().cloned());
                lines.push(Line::from(spans));
            }
        }
        f.render_widget(Paragraph::new(lines), area);
        if self.scroll > 0 {
            let tag = format!(" ↓ {} more lines · {} ", self.scroll, self.keys.label(Action::Bottom));
            let tw = width(&tag) as u16;
            let r = Rect {
                x: area.x + area.width.saturating_sub(tw + 1),
                y: area.y + area.height.saturating_sub(1),
                width: tw.min(area.width),
                height: 1,
            };
            f.render_widget(Paragraph::new(Span::styled(tag, p.fg(p.accent).add_modifier(Modifier::REVERSED))), r);
        }
    }

    fn draw_panel(&self, f: &mut Frame, area: Rect) {
        let p = self.p;
        let border = Border::default().borders(Borders::LEFT).border_style(p.faint());
        let inner = border.inner(area);
        f.render_widget(border, area);
        let cols = inner.width.saturating_sub(2) as usize;
        let head = |t: &str| Line::from(Span::styled(format!(" {t}"), p.bold(p.accent)));
        let mut lines: Vec<Line> = Vec::new();
        let Some(t) = &self.task else {
            lines.push(head("Task"));
            lines.push(Line::from(Span::styled(" No task yet.", p.faint())));
            f.render_widget(Paragraph::new(lines), inner);
            return;
        };
        lines.push(head("Task"));
        let req: Vec<Line> = wrap(&[Span::raw(t.request.clone())], cols, &[Span::raw(" ")], &[Span::raw(" ")]);
        let more = req.len() > 4;
        lines.extend(req.into_iter().take(4));
        if more {
            lines.push(Line::from(Span::styled(" …", p.faint())));
        }
        if !t.plan.is_empty() {
            let done = t.plan.iter().filter(|s| s.status == StepStatus::Done).count();
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::styled(" Plan", p.bold(p.accent)),
                Span::styled(format!(" {done}/{} ", t.plan.len()), p.faint()),
                Span::styled(block::progress(done, t.plan.len(), 10), p.fg(p.ok)),
            ]));
            for s in &t.plan {
                let (mark, style) = match s.status {
                    StepStatus::Done => (Span::styled(format!(" {} ", theme::OK), p.fg(p.ok)), p.muted()),
                    StepStatus::Active => (Span::styled(" ◉ ", p.bold(p.accent)), Style::new().add_modifier(Modifier::BOLD)),
                    StepStatus::Pending => (Span::styled(" ○ ", p.faint()), Style::new()),
                };
                lines.push(Line::from(vec![mark, Span::styled(truncate(&s.text, cols.saturating_sub(3)), style)]));
            }
        }
        if !t.changed.is_empty() {
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::styled(" Changes", p.bold(p.accent)),
                Span::styled(format!(" {} file{}", t.changed.len(), if t.changed.len() == 1 { "" } else { "s" }), p.faint()),
            ]));
            for c in t.changed.iter().take(8) {
                let (m, color) = match c.kind {
                    crate::snapshot::ChangeKind::Added => ("A", p.write),
                    crate::snapshot::ChangeKind::Modified => ("M", p.accent),
                    crate::snapshot::ChangeKind::Deleted => ("D", p.err),
                };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {m} "), p.fg(color)),
                    Span::raw(truncate(&c.path, cols.saturating_sub(3))),
                ]));
            }
            if t.changed.len() > 8 {
                lines.push(Line::from(Span::styled(format!("   … {} more", t.changed.len() - 8), p.faint())));
            }
        }
        if !t.checks.is_empty() {
            lines.push(Line::default());
            lines.push(head("Checks"));
            for c in &t.checks {
                let (m, style) = match (c.ok, c.stale) {
                    (_, true) => ("○", p.faint()),
                    (true, _) => (theme::OK, p.fg(p.ok)),
                    (false, _) => (theme::ERR, p.fg(p.err)),
                };
                let tail = if c.stale { " (stale)" } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {m} "), style),
                    Span::raw(truncate(&format!("{}{tail}", c.cmd), cols.saturating_sub(3))),
                ]));
            }
        }
        if !t.notes.is_empty() {
            lines.push(Line::default());
            lines.push(head("Notes"));
            for n in t.notes.iter().rev().take(5) {
                lines.extend(
                    wrap(&[Span::styled(n.text.clone(), p.muted())], cols, &[Span::styled(" · ", p.faint())], &[Span::raw("   ")])
                        .into_iter()
                        .take(2),
                );
            }
        }
        let (used, budget) = self.status.context;
        lines.push(Line::default());
        if let Some(pct) = (used * 100).checked_div(budget) {
            let pct = pct.min(100);
            lines.push(Line::from(vec![
                Span::styled(" Context ", p.bold(p.accent)),
                Span::styled(block::progress(pct, 100, 10), p.fg(p.read)),
                Span::styled(format!(" {pct}%"), p.faint()),
            ]));
        }
        if let Some(n) = t.checkpoint {
            lines.push(Line::from(Span::styled(format!(" ◆ checkpoint #{n} · /rewind"), p.faint())));
        }
        f.render_widget(Paragraph::new(lines), inner);
    }
}

/// Terminal tab title. The short id is the clock and process suffix of a session id
/// (`20261211-002600-04ab` becomes `002600-04ab`), so two Eviq tabs are not the same.
pub(crate) fn tab_title(id: &str, label: &str) -> String {
    let short = short_session(id);
    let label = if label.is_empty() { "new" } else { label };
    let mut end = label.len().min(42);
    while end > 0 && !label.is_char_boundary(end) {
        end -= 1;
    }
    match short.as_deref() {
        Some(id) => format!("eviq {id} {}", &label[..end]),
        None => format!("eviq {}", &label[..end]),
    }
}

fn short_session(id: &str) -> Option<String> {
    let parts: Vec<&str> = id.split('-').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [.., clock, suffix] if !clock.is_empty() && !suffix.is_empty() && parts.len() >= 3 => Some(format!("{clock}-{suffix}")),
        _ if id.len() > 12 => Some(id[id.len() - 8..].to_string()),
        _ if !id.is_empty() => Some(id.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_titles_keep_a_short_session_id() {
        assert_eq!(tab_title("20261211-002600-04ab", "fix the parser"), "eviq 002600-04ab fix the parser");
        assert_eq!(tab_title("", ""), "eviq new");
        let long = "x".repeat(80);
        assert!(tab_title("20261211-002600-04ab", &long).chars().count() < 70);
    }

    #[test]
    fn fuzzy_prefers_basenames_and_runs() {
        let a = fuzzy("main", "src/main.rs").unwrap();
        let b = fuzzy("main", "docs/maintenance/index.md").unwrap();
        assert!(a > b);
        assert!(fuzzy("xyz", "src/main.rs").is_none());
        assert!(fuzzy("smr", "src/main.rs").is_some());
    }

    #[test]
    fn plans_parse_back() {
        let steps = parse_plan("[x] Read\n[>] Fix\n[ ] Test\n");
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1].status, StepStatus::Active);
        assert_eq!(steps[2].text, "Test");
    }

    #[test]
    fn confirmations_keep_scrollback_keys() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let keys = KeyMap::new(&Default::default()).unwrap();
        let init = Init {
            keys,
            history: None,
            root: std::path::PathBuf::from("."),
            status: Status {
                model: "test".into(),
                mode: "guarded".into(),
                mode_label: None,
                ecosystem: Default::default(),
                name: None,
                id: String::new(),
                topic: String::new(),
                effort: None,
                context: (0, 0),
                computer: false,
                root: ".".into(),
                watching: false,
            },
            blocks: Vec::new(),
            steer: Arc::new(Mutex::new(Vec::new())),
            draft: None,
            custom: Vec::new(),
        };
        let mut app = App::new(init, tx);
        let (reply, reply_rx) = std::sync::mpsc::sync_channel(1);
        app.cards.push_back(Card::Confirm { title: "confirm".into(), body: "body".into(), reply });
        app.on_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
        assert_eq!(app.scroll, 10);
        assert!(reply_rx.try_recv().is_err(), "scrolling must not answer the confirmation");
        app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert_eq!(app.scroll, 0);
        assert!(reply_rx.try_recv().is_err(), "scrolling must not answer the confirmation");
    }

    #[test]
    fn compact_help_is_a_short_map_to_detailed_help() {
        let keys = KeyMap::new(&Default::default()).unwrap();
        let body = compact_help(&keys);
        assert!(body.lines().count() <= 24, "{}", body.lines().count());
        assert!(body.lines().map(str::len).max().unwrap_or(0) <= 80);
        assert!(body.contains("/race [2-8] PROMPT"));
        assert!(body.contains("/max [2-8] PROMPT"));
        assert!(body.contains("/help COMMAND"));
        assert!(!body.contains("/tutorial  "));
    }

    #[test]
    fn command_topics_have_detailed_help_and_aliases() {
        assert!(topic_help("race", &[]).unwrap().contains("private workspace copies"));
        assert!(topic_help("/max", &[]).unwrap().contains("maximum-capability mode"));
        assert!(topic_help("tasks", &[]).unwrap().contains("/tasks plan PROMPT"));
        assert!(topic_help("tasks", &[]).unwrap().contains("/tasks start [1-8]"));
        assert!(topic_help("tasks", &[]).unwrap().contains("/tasks stop"));
        assert!(topic_help("tasks", &[]).unwrap().contains("/tasks log"));
        assert!(topic_help("token", &[]).unwrap().contains("token use"));
        assert!(topic_help("tokens", &[]).unwrap().contains("Aliases: /token-help"));
        assert!(topic_help("quit", &[]).unwrap().contains("Quits Eviq"));
        assert!(topic_help("missing", &[]).is_none());
    }

    #[test]
    fn help_shortcuts_need_a_slash_and_custom_commands_win() {
        assert_eq!(help_shortcut("/review-help", &[]), Some("review"));
        assert_eq!(help_shortcut("review-help", &[]), None);
        let custom = vec![("review-help".to_string(), "custom".to_string())];
        assert_eq!(help_shortcut("/review-help", &custom), None);
    }

    #[test]
    fn every_builtin_command_has_detailed_help() {
        for (name, _) in COMMANDS {
            assert!(command_detail(name).is_some(), "missing detailed help for /{name}");
        }
    }
}
