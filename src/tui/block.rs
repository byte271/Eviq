//! The transcript is a list of blocks. Tool calls, thinking and long output fold to one header
//! line; the user decides what to open. Rendered lines are cached per width and state.

use std::time::Instant;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use similar::{ChangeTag, TextDiff};

use super::markdown;
use super::text::{hard_wrap, truncate, width, wrap};
use super::theme::{self, Palette};
use crate::tools::{Status, Step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Info,
    Good,
    Warn,
    Bad,
}

pub struct Call {
    pub id: String,
    pub tool: String,
    pub title: String,
    pub started: Instant,
    pub done: Option<Done>,
}

pub struct Done {
    pub summary: String,
    pub error: bool,
    /// The start of what the model saw.
    pub content: String,
    pub lines: usize,
    pub diff: Option<(String, String, String)>,
    pub secs: f32,
}

pub enum Body {
    User(String),
    /// A message the user handed over while Eviq worked.
    Steer(String),
    Reply(String),
    Thinking {
        text: String,
        since: Instant,
        secs: Option<u64>,
    },
    /// One call, or a run of calls that only look around.
    Calls(Vec<Call>),
    Shell {
        cmd: String,
        out: String,
        code: Option<String>,
        private: bool,
    },
    Note(Tone, String),
    Panel {
        title: String,
        body: String,
        mono: bool,
    },
    Diffs {
        title: String,
        files: Vec<(String, String, String)>,
    },
    Plan(Vec<Step>),
}

pub struct Block {
    pub body: Body,
    pub open: bool,
    ver: u64,
    cache: Option<(usize, bool, u64, Vec<Line<'static>>)>,
}

/// Tools that only look around; consecutive calls to them share one folded block.
pub fn explores(tool: &str) -> bool {
    matches!(tool, "read" | "find" | "grep" | "search" | "outline" | "recall" | "skill" | "note" | "focus" | "changes" | "diagnostics")
}

fn effect_color(tool: &str, p: &Palette) -> ratatui::style::Color {
    match tool {
        t if explores(t) => p.read,
        "edit" | "write" | "apply_patch" | "revert" => p.write,
        _ => p.exec,
    }
}

impl Block {
    pub fn new(body: Body) -> Self {
        let open = match &body {
            Body::Thinking { .. } | Body::Calls(_) => false,
            Body::Shell { .. } | Body::Panel { .. } => true,
            _ => true,
        };
        Self { body, open, ver: 0, cache: None }
    }

    pub fn closed(body: Body) -> Self {
        Self { open: false, ..Self::new(body) }
    }

    pub fn touch(&mut self) {
        self.ver += 1;
    }

    pub fn foldable(&self) -> bool {
        match &self.body {
            Body::Thinking { .. } | Body::Shell { .. } | Body::Panel { .. } | Body::Diffs { .. } => true,
            Body::Calls(calls) => {
                calls.len() > 1 || calls.iter().any(|c| c.done.as_ref().is_some_and(|d| d.diff.is_some() || !d.content.is_empty()))
            }
            _ => false,
        }
    }

    /// Still changing on its own (a spinner or a clock), so it must not be cached.
    fn live(&self) -> bool {
        match &self.body {
            Body::Thinking { secs, .. } => secs.is_none(),
            Body::Calls(calls) => calls.iter().any(|c| c.done.is_none()),
            Body::Shell { code, .. } => code.is_none(),
            _ => false,
        }
    }

    /// The plain text a copy takes.
    pub fn copy_text(&self) -> String {
        match &self.body {
            Body::User(t) | Body::Steer(t) | Body::Reply(t) | Body::Note(_, t) => t.clone(),
            Body::Thinking { text, .. } => text.clone(),
            Body::Calls(calls) => calls
                .iter()
                .map(|c| match &c.done {
                    Some(d) if !d.content.is_empty() => format!("{}\n{}", c.title, d.content),
                    _ => c.title.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
            Body::Shell { cmd, out, .. } => format!("$ {cmd}\n{out}"),
            Body::Panel { title, body, .. } => format!("{title}\n{body}"),
            Body::Diffs { files, .. } => {
                files.iter().map(|(path, before, after)| unified(path, before, after)).collect::<Vec<_>>().join("\n")
            }
            Body::Plan(steps) => crate::tools::render_plan(steps),
        }
    }

    pub fn lines(&mut self, cols: usize, ms: u64, p: &Palette) -> &[Line<'static>] {
        let live = self.live();
        let stale = !matches!(&self.cache, Some((c, o, v, _)) if *c == cols && *o == self.open && *v == self.ver);
        if live || stale {
            let lines = self.render(cols.max(10), ms, p);
            self.cache = Some((cols, self.open, self.ver, lines));
        }
        &self.cache.as_ref().expect("rendered").3
    }

    fn fold(&self, p: &Palette) -> Span<'static> {
        if !self.foldable() {
            Span::raw("  ")
        } else if self.open {
            Span::styled(format!("{} ", theme::OPEN), p.faint())
        } else {
            Span::styled(format!("{} ", theme::CLOSED), p.faint())
        }
    }

    fn render(&self, cols: usize, ms: u64, p: &Palette) -> Vec<Line<'static>> {
        let spin = theme::SPINNER[(ms / 80) as usize % theme::SPINNER.len()];
        match &self.body {
            Body::User(text) => {
                let first = [Span::styled(format!("{} ", theme::PROMPT), p.bold(p.accent))];
                text.lines()
                    .enumerate()
                    .flat_map(|(i, l)| {
                        let lead: &[Span<'static>] = if i == 0 { &first } else { &[] };
                        let mut lead = lead.to_vec();
                        if i > 0 {
                            lead.push(Span::raw("  "));
                        }
                        wrap(&[Span::styled(l.to_string(), Style::new().add_modifier(Modifier::BOLD))], cols, &lead, &[Span::raw("  ")])
                    })
                    .collect()
            }
            Body::Steer(text) => {
                let first = [Span::styled(format!("{} ", theme::STEER), p.fg(p.accent))];
                wrap(&[Span::styled(text.clone(), p.muted())], cols, &first, &[Span::raw("  ")])
            }
            Body::Reply(text) => markdown::render(text, cols, p),
            Body::Thinking { text, since, secs } => {
                let label = match secs {
                    Some(s) => format!("Thought for {}", duration(*s as f32)),
                    None => format!("Thinking… {}", duration(since.elapsed().as_secs_f32())),
                };
                let mut head = vec![
                    self.fold(p),
                    Span::styled(format!("{} ", theme::THINK), p.fg(p.exec)),
                    Span::styled(label, p.muted().add_modifier(Modifier::ITALIC)),
                ];
                if !self.open && secs.is_none() {
                    let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
                    let room = cols.saturating_sub(spans_w(&head) + 3);
                    if room > 8 && !last.is_empty() {
                        head.push(Span::styled(format!("  {}", truncate(last.trim(), room)), p.faint().add_modifier(Modifier::ITALIC)));
                    }
                }
                let mut out = vec![Line::from(head)];
                if self.open {
                    let gutter = [Span::styled(format!("  {} ", theme::GUTTER), p.faint())];
                    for l in text.lines() {
                        out.extend(wrap(&[Span::styled(l.to_string(), p.muted().add_modifier(Modifier::ITALIC))], cols, &gutter, &gutter));
                    }
                }
                out
            }
            Body::Calls(calls) => self.render_calls(calls, cols, spin, p),
            Body::Shell { cmd, out, code, private } => {
                let status = match code.as_deref() {
                    None => Span::styled(format!("{spin} "), p.fg(p.exec)),
                    Some("0") => Span::styled(format!("{} ", theme::OK), p.fg(p.ok)),
                    Some(_) => Span::styled(format!("{} ", theme::ERR), p.fg(p.err)),
                };
                let n = out.lines().count();
                let mut tail = match code.as_deref() {
                    None => String::new(),
                    Some(c) => format!("  exit {c} · {n} line{}", if n == 1 { "" } else { "s" }),
                };
                if *private {
                    tail.push_str(" · private");
                }
                let head = vec![self.fold(p), status, Span::styled(format!("$ {cmd}"), p.bold(p.exec)), Span::styled(tail, p.faint())];
                let mut lines = vec![Line::from(head)];
                if self.open {
                    let all: Vec<&str> = out.lines().collect();
                    let skip = all.len().saturating_sub(if code.is_none() { 12 } else { 400 });
                    if skip > 0 {
                        lines.push(Line::from(Span::styled(format!("    … {skip} earlier lines"), p.faint())));
                    }
                    let gutter = [Span::styled(format!("  {} ", theme::GUTTER), p.faint())];
                    for l in &all[skip..] {
                        lines.extend(hard_wrap(l, Style::new(), cols, &gutter, &gutter));
                    }
                }
                lines
            }
            Body::Note(tone, text) => {
                let (glyph, style) = match tone {
                    Tone::Quiet => ("", p.faint()),
                    Tone::Info => (theme::INFO, p.muted()),
                    Tone::Good => (theme::OK, p.fg(p.ok)),
                    Tone::Warn => (theme::WARN, p.fg(p.warn)),
                    Tone::Bad => (theme::ERR, p.fg(p.err)),
                };
                let first: Vec<Span<'static>> = if glyph.is_empty() { vec![] } else { vec![Span::styled(format!("{glyph} "), style)] };
                let rest = [Span::raw(" ".repeat(spans_w(&first)))];
                text.lines()
                    .enumerate()
                    .flat_map(|(i, l)| wrap(&[Span::styled(l.to_string(), style)], cols, if i == 0 { &first } else { &rest }, &rest))
                    .collect()
            }
            Body::Panel { title, body, mono } => {
                let head = vec![self.fold(p), Span::styled(title.clone(), p.bold(p.accent))];
                let mut lines = vec![Line::from(head)];
                if self.open {
                    if *mono {
                        let pad = [Span::raw("  ")];
                        for l in body.lines() {
                            lines.extend(hard_wrap(l, Style::new(), cols, &pad, &pad));
                        }
                    } else {
                        for l in markdown::render(body, cols.saturating_sub(2), p) {
                            let mut spans = vec![Span::raw("  ")];
                            spans.extend(l.spans);
                            lines.push(Line::from(spans));
                        }
                    }
                }
                lines
            }
            Body::Diffs { title, files } => {
                let mut lines = vec![Line::from(vec![self.fold(p), Span::styled(title.clone(), p.bold(p.accent))])];
                if self.open {
                    for (path, before, after) in files {
                        let (added, removed) = delta(before, after);
                        lines.push(Line::from(vec![
                            Span::raw("  "),
                            Span::styled(path.clone(), Style::new().add_modifier(Modifier::BOLD)),
                            Span::styled(format!("  +{added}"), p.fg(p.write)),
                            Span::styled(format!(" −{removed}"), p.fg(p.err)),
                        ]));
                        lines.extend(diff(path, before, after, cols, 120, p));
                    }
                }
                lines
            }
            Body::Plan(steps) => {
                let done = steps.iter().filter(|s| s.status == Status::Done).count();
                let mut lines = vec![Line::from(vec![
                    Span::raw("  "),
                    Span::styled("☰ Plan", p.bold(p.accent)),
                    Span::styled(format!("  {done}/{}", steps.len()), p.faint()),
                    Span::raw("  "),
                    Span::styled(progress(done, steps.len(), 12), p.fg(p.ok)),
                ])];
                for s in steps {
                    let (mark, text) = match s.status {
                        Status::Done => (Span::styled(format!("{} ", theme::OK), p.fg(p.ok)), p.muted()),
                        Status::Active => (Span::styled("◉ ", p.bold(p.accent)), p.bold(p.text)),
                        Status::Pending => (Span::styled("○ ", p.faint()), Style::new()),
                    };
                    lines.extend(wrap(&[Span::styled(s.text.clone(), text)], cols, &[Span::raw("    "), mark], &[Span::raw("      ")]));
                }
                lines
            }
        }
    }

    fn render_calls(&self, calls: &[Call], cols: usize, spin: &str, p: &Palette) -> Vec<Line<'static>> {
        let status = |c: &Call| match &c.done {
            None => Span::styled(format!("{spin} "), p.fg(effect_color(&c.tool, p))),
            Some(d) if d.error => Span::styled(format!("{} ", theme::ERR), p.fg(p.err)),
            Some(_) => Span::styled(format!("{} ", theme::OK), p.fg(p.ok)),
        };
        let title = |c: &Call| {
            let (verb, rest) = c.title.split_once(' ').unwrap_or((&c.title, ""));
            vec![
                Span::styled(verb.to_string(), p.bold(effect_color(&c.tool, p))),
                Span::styled(if rest.is_empty() { String::new() } else { format!(" {rest}") }, Style::new()),
            ]
        };
        let summary = |c: &Call| -> Option<Span<'static>> {
            let d = c.done.as_ref()?;
            let s = d.summary.strip_prefix(&c.title).map(|s| s.trim_start_matches([' ', '→'])).unwrap_or(&d.summary).trim();
            let s = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')).unwrap_or(s);
            (!s.is_empty()).then(|| Span::styled(format!("  → {s}"), if d.error { p.fg(p.err) } else { p.faint() }))
        };
        let mut lines = Vec::new();
        if calls.len() > 1 {
            let running = calls.iter().find(|c| c.done.is_none());
            let mut counts: Vec<(String, usize)> = Vec::new();
            for c in calls {
                match counts.iter_mut().find(|(t, _)| *t == c.tool) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((c.tool.clone(), 1)),
                }
            }
            let what: Vec<String> = counts.iter().map(|(t, n)| if *n > 1 { format!("{t} ×{n}") } else { t.clone() }).collect();
            let failed = calls.iter().filter(|c| c.done.as_ref().is_some_and(|d| d.error)).count();
            let lead = match running {
                Some(c) => status(c),
                None if failed > 0 => Span::styled(format!("{} ", theme::WARN), p.fg(p.warn)),
                None => Span::styled(format!("{} ", theme::OK), p.fg(p.ok)),
            };
            let mut head = vec![self.fold(p), lead, Span::styled(if running.is_some() { "Exploring" } else { "Explored" }, p.bold(p.read))];
            head.push(Span::styled(format!(" · {}", what.join(", ")), p.muted()));
            if let Some(c) = running.filter(|_| !self.open) {
                let room = cols.saturating_sub(spans_w(&head) + 4);
                head.push(Span::styled(format!("  {}", truncate(&c.title, room)), p.faint()));
            }
            if failed > 0 {
                head.push(Span::styled(format!(" · {failed} failed"), p.fg(p.warn)));
            }
            lines.push(Line::from(head));
            if self.open {
                for c in calls {
                    let mut l = vec![Span::raw("    "), status(c)];
                    l.extend(title(c));
                    l.extend(summary(c));
                    lines.extend(wrap(&l, cols, &[], &[Span::raw("      ")]));
                }
            }
            return lines;
        }
        let Some(c) = calls.first() else { return lines };
        let mut head = vec![self.fold(p), status(c)];
        head.extend(title(c));
        head.extend(summary(c));
        if let Some(d) = &c.done
            && d.secs >= 1.0
            && !matches!(c.tool.as_str(), "shell" | "jobs")
        {
            head.push(Span::styled(format!("  {}", duration(d.secs)), p.faint()));
        }
        lines.extend(wrap(&head, cols, &[], &[Span::raw("    ")]));
        if self.open
            && let Some(d) = &c.done
        {
            if let Some((path, before, after)) = &d.diff {
                lines.extend(diff(path, before, after, cols, 60, p));
            } else if !d.content.is_empty() {
                let gutter = [Span::styled(format!("  {} ", theme::GUTTER), p.faint())];
                let shown: Vec<&str> = d.content.lines().take(40).collect();
                for l in &shown {
                    lines.extend(hard_wrap(l, p.muted(), cols, &gutter, &gutter));
                }
                if d.lines > shown.len() {
                    lines.push(Line::from(Span::styled(format!("    … {} more lines", d.lines - shown.len()), p.faint())));
                }
            }
        }
        lines
    }
}

fn spans_w(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| width(&s.content)).sum()
}

pub fn duration(secs: f32) -> String {
    if secs < 10.0 {
        format!("{secs:.1}s")
    } else if secs < 60.0 {
        format!("{secs:.0}s")
    } else {
        format!("{}m {:02}s", secs as u64 / 60, secs as u64 % 60)
    }
}

pub fn progress(done: usize, total: usize, cells: usize) -> String {
    let filled = if total == 0 { 0 } else { (done * cells).div_ceil(total).min(cells) };
    format!("{}{}", "━".repeat(filled), "╌".repeat(cells - filled))
}

/// A unified diff with line numbers, capped at `max` lines.
pub fn diff(path: &str, before: &str, after: &str, cols: usize, max: usize, p: &Palette) -> Vec<Line<'static>> {
    let d = TextDiff::from_lines(before, after);
    let mut out = Vec::new();
    let mut hidden = 0;
    for (g, group) in d.grouped_ops(2).iter().enumerate() {
        if g > 0 && out.len() < max {
            out.push(Line::from(Span::styled("      ⋯", p.faint())));
        }
        for op in group {
            for ch in d.iter_changes(op) {
                if out.len() >= max {
                    hidden += 1;
                    continue;
                }
                let text = ch.value().trim_end_matches(['\n', '\r']);
                let (n, mark, style) = match ch.tag() {
                    ChangeTag::Delete => (ch.old_index(), "-", p.fg(p.err)),
                    ChangeTag::Insert => (ch.new_index(), "+", p.fg(p.write)),
                    ChangeTag::Equal => (ch.new_index(), " ", p.muted()),
                };
                let num = n.map_or(String::new(), |n| (n + 1).to_string());
                let lead = [Span::styled(format!("  {num:>5} "), p.faint()), Span::styled(format!("{mark} "), style)];
                let rest = [Span::raw(" ".repeat(10))];
                out.extend(hard_wrap(text, style, cols, &lead, &rest));
            }
        }
    }
    if hidden > 0 {
        out.push(Line::from(Span::styled(format!("      … {hidden} more diff lines in {path}"), p.faint())));
    }
    out
}

/// A plain unified diff, for copying.
fn unified(path: &str, before: &str, after: &str) -> String {
    TextDiff::from_lines(before, after).unified_diff().context_radius(3).header(&format!("a/{path}"), &format!("b/{path}")).to_string()
}

/// `+3 −1` for a diff header.
pub fn delta(before: &str, after: &str) -> (usize, usize) {
    crate::tools::line_delta(before, after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    fn call(tool: &str, title: &str, summary: &str) -> Call {
        Call {
            id: title.into(),
            tool: tool.into(),
            title: title.into(),
            started: Instant::now(),
            done: Some(Done { summary: summary.into(), error: false, content: "line".into(), lines: 1, diff: None, secs: 0.1 }),
        }
    }

    #[test]
    fn explore_runs_fold_to_one_line() {
        let p = Palette::plain();
        let mut b = Block::new(Body::Calls(vec![
            call("read", "read a.rs", "read a.rs (3 lines)"),
            call("grep", "grep foo", "grep /foo/ (2 matches)"),
            call("read", "read b.rs", "b"),
        ]));
        let closed = text(b.lines(60, 0, &p));
        assert_eq!(closed.len(), 1);
        assert!(closed[0].contains("Explored · read ×2, grep"), "{closed:?}");
        b.open = true;
        assert_eq!(b.lines(60, 0, &p).len(), 4, "opening lists every call");
    }

    #[test]
    fn plans_and_diffs_render() {
        let p = Palette::plain();
        let steps = vec![
            Step { text: "Read".into(), status: Status::Done },
            Step { text: "Fix".into(), status: Status::Active },
            Step { text: "Test".into(), status: Status::Pending },
        ];
        let plan = text(Block::new(Body::Plan(steps)).lines(40, 0, &p));
        assert!(plan[0].contains("1/3"));
        assert_eq!(&plan[1..], ["    ✓ Read", "    ◉ Fix", "    ○ Test"]);
        let d = text(&diff("a", "one\ntwo\n", "one\n2\n", 40, 10, &p));
        assert!(d.iter().any(|l| l.contains("- two")) && d.iter().any(|l| l.contains("+ 2")), "{d:?}");
        assert_eq!(progress(1, 3, 6), "━━╌╌╌╌");
    }
}
