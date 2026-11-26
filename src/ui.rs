//! Terminal rendering: streaming Markdown, tool activity, diffs and approval prompts.

use std::io::{IsTerminal, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{self, Event as Key, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use serde_json::Value;
use similar::{ChangeTag, TextDiff};

use crate::agent::{Approval, Event, Host, list_changes};
use crate::cancel::Cancel;
use crate::message::Usage;

static COLOR: AtomicBool = AtomicBool::new(false);

pub fn init_color() {
    let on =
        std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() && std::env::var("TERM").map_or(true, |t| t != "dumb");
    COLOR.store(on, Ordering::Relaxed);
}

/// Wraps `s` in an SGR sequence when color is enabled.
pub fn paint(code: &str, s: &str) -> String {
    if COLOR.load(Ordering::Relaxed) { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
}

pub fn color() -> bool {
    COLOR.load(Ordering::Relaxed)
}

pub fn dim(s: &str) -> String {
    paint("2", s)
}

fn set(code: &str) -> &str {
    if COLOR.load(Ordering::Relaxed) { code } else { "" }
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const CODE: &str = "\x1b[38;5;253;48;5;236m";
const HEAD: &str = "\x1b[1m";
const QUOTE: &str = "\x1b[2;3m";

/// Streaming Markdown renderer: decides each line's style from its first characters, then styles
/// inline code and bold as text arrives, so output never waits for a full paragraph.
#[derive(Default)]
struct Markdown {
    head: String,
    line_start: bool,
    /// Inside a ``` block.
    fenced: bool,
    /// The whole line has one style (fence, code, heading); no inline parsing.
    verbatim: bool,
    code: bool,
    bold: bool,
    star: bool,
}

impl Markdown {
    fn new() -> Self {
        Self { line_start: true, ..Self::default() }
    }

    fn push(&mut self, text: &str, out: &mut String) {
        for c in text.chars() {
            if self.line_start {
                if c == '\n' {
                    let head = std::mem::take(&mut self.head);
                    self.begin(&head, out);
                    self.newline(out);
                    continue;
                }
                self.head.push(c);
                let t = self.head.trim_start();
                let undecided = t.is_empty() || (t.len() < 3 && t.chars().all(|c| matches!(c, '#' | '`' | '>')));
                if !undecided {
                    let head = std::mem::take(&mut self.head);
                    self.begin(&head, out);
                }
            } else if c == '\n' {
                self.newline(out);
            } else {
                self.inline(c, out);
            }
        }
    }

    fn begin(&mut self, head: &str, out: &mut String) {
        self.line_start = false;
        let t = head.trim_start();
        let style = if t.starts_with("```") {
            self.fenced = !self.fenced;
            Some("\x1b[2m")
        } else if self.fenced {
            Some(CODE)
        } else if t.starts_with('#') {
            Some(HEAD)
        } else {
            None
        };
        if let Some(style) = style {
            self.verbatim = true;
            out.push_str(set(style));
            out.push_str(head);
            return;
        }
        if t.starts_with('>') {
            out.push_str(set(QUOTE));
        }
        for c in head.chars() {
            self.inline(c, out);
        }
    }

    fn inline(&mut self, c: char, out: &mut String) {
        if self.verbatim {
            out.push(c);
            return;
        }
        if self.star && c != '*' {
            out.push('*');
        }
        let star = std::mem::take(&mut self.star);
        match c {
            '`' => {
                self.code = !self.code;
                out.push_str(set(if self.code { CODE } else { RESET }));
                if !self.code && self.bold {
                    out.push_str(set(BOLD));
                }
            }
            '*' if self.code => out.push('*'),
            '*' if star => {
                self.bold = !self.bold;
                out.push_str(set(if self.bold { BOLD } else { RESET }));
            }
            '*' => self.star = true,
            c => out.push(c),
        }
    }

    fn newline(&mut self, out: &mut String) {
        if self.star {
            out.push('*');
        }
        out.push_str(set(RESET));
        out.push('\n');
        *self = Self { fenced: self.fenced, ..Self::new() };
    }

    /// Ends any partial line.
    fn finish(&mut self, out: &mut String) {
        if !self.head.is_empty() {
            let head = std::mem::take(&mut self.head);
            self.begin(&head, out);
        }
        if !self.line_start {
            self.newline(out);
        }
        *self = Self::new();
    }
}

/// Colored unified diff, capped at `max` lines.
pub fn diff(path: &str, before: &str, after: &str, max: usize) -> String {
    let d = TextDiff::from_lines(before, after);
    let mut out = String::new();
    let mut shown = 0;
    let mut hidden = 0;
    for group in d.grouped_ops(2) {
        for op in group {
            for ch in d.iter_changes(&op) {
                if shown >= max {
                    hidden += 1;
                    continue;
                }
                let line = ch.value().trim_end_matches(['\n', '\r']);
                let (n, mark, code) = match ch.tag() {
                    ChangeTag::Delete => (ch.old_index(), '-', "31"),
                    ChangeTag::Insert => (ch.new_index(), '+', "32"),
                    ChangeTag::Equal => (ch.new_index(), ' ', "2"),
                };
                let num = n.map_or(String::new(), |n| (n + 1).to_string());
                out.push_str(&format!("    {} {}\n", dim(&format!("{num:>4}")), paint(code, &format!("{mark} {line}"))));
                shown += 1;
            }
        }
    }
    if hidden > 0 {
        out.push_str(&dim(&format!("    … {hidden} more diff lines in {path}\n")));
    }
    out
}

fn tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

pub fn usage_line(u: &Usage) -> String {
    let input = u.input + u.cache_read + u.cache_write;
    let mut s = format!("{} in · {} out", tokens(input), tokens(u.output));
    if input > 0 && u.cache_read > 0 {
        s.push_str(&format!(" · {}% cached", u.cache_read * 100 / input));
    }
    s
}

use crate::mascot::{self, Act};

/// The live status block (Pip plus "Cooking… 12s") shown while a turn runs and nothing else is
/// printing. All terminal output goes through `write` so the block is erased before anything lands.
struct Status {
    busy: Option<std::time::Instant>,
    idle: (Act, &'static str),
    /// While a tool runs, its pose and verb replace the idle ones.
    tool: Option<(Act, &'static str)>,
    shown: bool,
    /// The cursor is at the start of a line, the only place the block may be drawn.
    fresh: bool,
    quiet: Option<std::time::Instant>,
    streamed: usize,
}

static STATUS: std::sync::Mutex<Status> = std::sync::Mutex::new(Status {
    busy: None,
    idle: (Act::Cook, "Cooking"),
    tool: None,
    shown: false,
    fresh: true,
    quiet: None,
    streamed: 0,
});

/// Erases the status block and leaves the cursor where it began.
const CLEAR: &str = "\r\x1b[2K\x1b[1A\x1b[2K\x1b[1A\x1b[2K\x1b[1A\x1b[2K";

fn status() -> std::sync::MutexGuard<'static, Status> {
    STATUS.lock().unwrap_or_else(|e| e.into_inner())
}

fn write(s: &str) {
    let mut st = status();
    let mut out = std::io::stdout().lock();
    if std::mem::take(&mut st.shown) {
        let _ = out.write_all(CLEAR.as_bytes());
    }
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
    if !s.is_empty() {
        st.fresh = s.ends_with('\n');
        st.quiet = Some(std::time::Instant::now());
    }
}

/// Starts or stops the status block for a turn.
pub fn busy(on: bool) {
    if !COLOR.load(Ordering::Relaxed) {
        return;
    }
    {
        let mut st = status();
        st.busy = on.then(std::time::Instant::now);
        st.streamed = 0;
        st.tool = None;
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as usize / 1000);
        st.idle = mascot::idle(seed);
    }
    if !on {
        write("");
        return;
    }
    static TICKER: std::sync::Once = std::sync::Once::new();
    TICKER.call_once(|| {
        std::thread::spawn(|| {
            let mut tick = 0usize;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(90));
                tick = tick.wrapping_add(1);
                let mut st = status();
                let Some(since) = st.busy else { continue };
                if !st.fresh || st.quiet.is_some_and(|q| q.elapsed().as_millis() < 300) {
                    continue;
                }
                let mut info = format!("{}s", since.elapsed().as_secs());
                if st.streamed > 0 {
                    info.push_str(&format!(" · ↓ {} tokens", tokens(st.streamed as u64 / 4)));
                }
                let (act, verb) = st.tool.unwrap_or(st.idle);
                let mut block = String::from(if st.shown { CLEAR } else { "" });
                for (i, row) in mascot::frame(act, tick / 2).iter().enumerate() {
                    block.push_str(&format!("\r\x1b[2K  {row}"));
                    if i == mascot::ROWS - 2 {
                        block.push_str(&format!("  \x1b[1m{verb}…\x1b[0m \x1b[2m({info} · ctrl-c to interrupt)\x1b[0m"));
                    }
                    if i + 1 < mascot::ROWS {
                        block.push('\n');
                    }
                }
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(block.as_bytes());
                let _ = out.flush();
                st.shown = true;
            }
        });
    });
}

/// The interactive terminal host.
pub struct Term {
    md: Markdown,
    thinking: bool,
    last_call: Option<String>,
    pub cancel: Option<Cancel>,
    pub turn_usage: Usage,
    pub show_thinking: bool,
    /// Lines typed during the turn that the model has not seen yet.
    pub steered: Vec<String>,
}

impl Term {
    pub fn new() -> Self {
        Self {
            md: Markdown::new(),
            thinking: false,
            last_call: None,
            cancel: None,
            turn_usage: Usage::default(),
            show_thinking: true,
            steered: Vec::new(),
        }
    }

    fn print(&self, s: &str) {
        write(s);
    }

    /// Closes any open text or thinking stream so the next item starts on a fresh line.
    pub fn settle(&mut self) {
        let mut out = String::new();
        self.md.finish(&mut out);
        if self.thinking {
            out.push_str(set(RESET));
            out.push('\n');
            self.thinking = false;
        }
        self.print(&out);
    }

    /// Collects lines typed during a turn. The terminal stays in line mode while Eviq works, so
    /// stdin turns readable only once the user presses Enter.
    fn take_typed(&mut self) {
        #[cfg(unix)]
        while std::io::stdin().is_terminal() {
            let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd, zero timeout.
            if unsafe { libc::poll(&mut fd, 1, 0) } <= 0 {
                break;
            }
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            if !line.trim().is_empty() {
                self.steered.push(line.trim().to_string());
            }
        }
    }

    /// Keeps finished typed lines for steering and drops a half-typed one, so keys pressed
    /// before a prompt was shown cannot answer it.
    fn clear_typeahead(&mut self) {
        self.take_typed();
        #[cfg(unix)]
        // SAFETY: discards pending input on stdin; no memory is involved.
        unsafe {
            libc::tcflush(0, libc::TCIFLUSH);
        }
    }

    fn key(&mut self) -> Approval {
        self.clear_typeahead();
        if !std::io::stdin().is_terminal() || terminal::enable_raw_mode().is_err() {
            return Approval::Deny("no terminal available to approve this".into());
        }
        let answer = loop {
            let Ok(Key::Key(k)) = event::read() else { continue };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            match k.code {
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    if let Some(c) = &self.cancel {
                        c.fire();
                    }
                    break Approval::Deny("the user interrupted".into());
                }
                KeyCode::Char('y') | KeyCode::Enter => break Approval::Once,
                KeyCode::Char('a') => break Approval::Always,
                KeyCode::Char('n') | KeyCode::Esc => break Approval::Deny(String::new()),
                _ => {}
            }
        };
        let _ = terminal::disable_raw_mode();
        answer
    }
}

impl Host for Term {
    fn event(&mut self, e: Event) {
        match e {
            Event::Text { text } => {
                status().streamed += text.len();
                if self.thinking {
                    self.settle();
                }
                let mut out = String::new();
                self.md.push(&text, &mut out);
                self.print(&out);
            }
            Event::Thinking { text } => {
                status().streamed += text.len();
                if !self.show_thinking {
                    return;
                }
                if !self.thinking {
                    self.settle();
                    self.thinking = true;
                    self.print(&format!("{}✻ ", set("\x1b[2;3m")));
                }
                self.print(&text);
            }
            Event::Call { id, tool, title } => {
                status().tool = Some(mascot::for_tool(&tool, &title));
                self.settle();
                self.print(&format!("{} {}\n", paint("1", "●"), paint("1", &title)));
                self.last_call = Some(id);
            }
            Event::Result { id, title, outcome } => {
                status().tool = None;
                let adjacent = self.last_call.as_deref() == Some(&id);
                let summary = match outcome.summary.strip_prefix(&title) {
                    Some(rest) if adjacent => rest.trim_start_matches([' ', '→']).to_string(),
                    Some(_) => outcome.summary.clone(),
                    None if adjacent => outcome.summary.clone(),
                    None => format!("{title} → {}", outcome.summary),
                };
                let line = if outcome.error { paint("31", &summary) } else { dim(&summary) };
                let mut out = format!("  {} {line}\n", dim("⎿"));
                if let Some(d) = &outcome.diff {
                    out.push_str(&diff(&d.path, &d.before, &d.after, 40));
                }
                self.print(&out);
            }
            Event::External { changes } => {
                self.settle();
                self.print(&paint("33", &format!("  Files changed outside Eviq since the last step:\n{}", list_changes(&changes, 12))));
            }
            Event::Checkpoint { n, changes } => {
                let s = if changes.len() == 1 { "" } else { "s" };
                self.print(&dim(&format!("  ◆ checkpoint #{n} · {} file{s} changed · /undo reverts the whole prompt\n", changes.len())));
            }
            Event::Context { tokens: t, .. } => {
                self.settle();
                self.print(&dim(&format!("  ◇ older history folded deterministically · ~{} tokens\n", tokens(t as u64))));
            }
            Event::Usage { usage } => self.turn_usage.add(usage),
            Event::Notice { text } => {
                self.settle();
                self.print(&paint("33", &format!("  {text}\n")));
            }
        }
    }

    fn approve(&mut self, tool: &str, title: &str, input: &Value) -> Approval {
        self.settle();
        let what = match input.get("command").and_then(Value::as_str) {
            Some(cmd) => cmd.lines().map(|l| format!("    {}", paint("1", l))).collect::<Vec<_>>().join("\n"),
            None => format!("    {}", paint("1", title)),
        };
        let hint = match crate::policy::prefix(input.get("command").and_then(Value::as_str).unwrap_or("")) {
            Some(p) if tool == "shell" => format!("always `{p}`"),
            _ if tool == "shell" => "always (this exact command)".into(),
            _ => format!("always {}", crate::policy::rule(tool, input)),
        };
        self.print(&format!(
            "{} Eviq wants to run {tool}:\n{what}\n  {} yes  {} {hint}  {} no ",
            paint("33", "?"),
            paint("1;32", "[y]"),
            paint("1;36", "[a]"),
            paint("1;31", "[n]"),
        ));
        let answer = self.key();
        self.print(&format!(
            "{}\n",
            match &answer {
                Approval::Once => "yes",
                Approval::Always => "always",
                Approval::Deny(_) => "no",
            }
        ));
        answer
    }

    fn steer(&mut self) -> Vec<String> {
        self.take_typed();
        std::mem::take(&mut self.steered)
    }

    fn ask(&mut self, questions: &[crate::agent::Question]) -> Option<Vec<String>> {
        self.settle();
        if !std::io::stdin().is_terminal() {
            return None;
        }
        self.clear_typeahead();
        let mut answers = Vec::with_capacity(questions.len());
        for q in questions {
            let mut text = format!("{} {}\n", paint("33", "?"), paint("1", &q.question));
            for (i, o) in q.options.iter().enumerate() {
                text.push_str(&format!("  {} {o}\n", paint("1;36", &format!("{}.", i + 1))));
            }
            let how = match (q.options.is_empty(), q.multiple) {
                (true, _) => "type an answer",
                (false, false) => "pick a number, or type an answer",
                (false, true) => "pick numbers like 1,3, or type an answer",
            };
            text.push_str(&dim(&format!("  {how}; enter skips\n")));
            self.print(&text);
            self.print(&paint("1", "  › "));
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).ok()? == 0 {
                return None;
            }
            answers.push(choose(line.trim(), &q.options, q.multiple));
        }
        Some(answers)
    }
}

/// Maps `1` or `1,3` to the numbered options; anything else is the user's own words.
fn choose(line: &str, options: &[String], multiple: bool) -> String {
    let picks: Option<Vec<&String>> = line
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<usize>().ok().and_then(|n| options.get(n.wrapping_sub(1))))
        .collect();
    match picks {
        Some(p) if !p.is_empty() && (multiple || p.len() == 1) => p.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
        _ => line.to_string(),
    }
}

/// Non-interactive host: streams the answer to stdout and activity to stderr, or NDJSON events.
pub struct Headless {
    pub json: bool,
    pub auto: bool,
    pub usage: Usage,
    /// Text was printed without a trailing newline.
    pub open: bool,
}

impl Host for Headless {
    fn event(&mut self, e: Event) {
        if let Event::Usage { usage } = &e {
            self.usage.add(*usage);
        }
        if self.json {
            let mut out = std::io::stdout().lock();
            let _ = serde_json::to_writer(&mut out, &e);
            let _ = out.write_all(b"\n");
            let _ = out.flush();
            return;
        }
        match e {
            Event::Text { text } => {
                print!("{text}");
                let _ = std::io::stdout().flush();
                self.open = !text.ends_with('\n');
            }
            Event::Call { title, .. } => {
                if std::mem::take(&mut self.open) {
                    println!();
                }
                eprintln!("● {title}");
            }
            Event::Result { outcome, .. } => eprintln!("  ⎿ {}", outcome.summary),
            Event::Checkpoint { n, changes } => eprintln!("  ◆ checkpoint #{n} · {} changed", changes.len()),
            Event::Notice { text } => eprintln!("  {text}"),
            Event::External { changes } => eprint!("  changed outside Eviq:\n{}", list_changes(&changes, 12)),
            _ => {}
        }
    }

    fn approve(&mut self, _: &str, _: &str, _: &Value) -> Approval {
        if self.auto {
            Approval::Once
        } else {
            Approval::Deny("Eviq is running non-interactively and this needs approval; the user can allow it in config `allow` or rerun with --mode full".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_map_numbers_to_options() {
        let opts = ["Postgres".to_string(), "SQLite".to_string(), "None".to_string()];
        assert_eq!(choose("2", &opts, false), "SQLite");
        assert_eq!(choose("1, 3", &opts, true), "Postgres, None");
        assert_eq!(choose("1,3", &opts, false), "1,3", "a poll takes one choice; anything else is the user's words");
        assert_eq!(choose("9", &opts, false), "9");
        assert_eq!(choose("MySQL please", &opts, false), "MySQL please");
        assert_eq!(choose("", &opts, false), "");
    }

    fn render(chunks: &[&str]) -> String {
        COLOR.store(true, Ordering::Relaxed);
        let mut md = Markdown::new();
        let mut out = String::new();
        for c in chunks {
            md.push(c, &mut out);
        }
        md.finish(&mut out);
        out
    }

    #[test]
    fn markdown_is_independent_of_chunking() {
        let text = "# Title\nSome `code` and **bold** text, 2*3.\n```rust\nlet a = `x`;\n```\n> quote";
        let whole = render(&[text]);
        let chars: Vec<String> = text.chars().map(String::from).collect();
        let split = render(&chars.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(whole, split);
        assert!(whole.contains("\x1b[1mbold\x1b[0m"));
        assert!(whole.contains("2*3."));
        assert!(whole.contains("let a = `x`;"), "code blocks are verbatim");
        assert!(!whole.contains("**"));
    }
}
