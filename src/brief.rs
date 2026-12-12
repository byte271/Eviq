//! The task brief: what the model must not forget, restated by Eviq from the workspace and from
//! what actually ran, never from the model's own account. Before each request Eviq appends to the
//! conversation, and records in the log:
//!
//! - `<eviq-file>` views of focused files that changed since the model last saw them;
//! - `<eviq-brief>` when its content changed, or when the last one has drifted far back: the user's
//!   request in long turns, the plan, the model's notes, files changed in this task, the latest
//!   verification results, reads that went stale, and actions the user declined.
//!
//! Nothing already sent is rewritten, so prompt caches keep hitting and provider reasoning stays
//! valid. Older views are folded away like any other output once history grows.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::agent::Agent;
use crate::message::{Block, Message};
use crate::redact;
use crate::snapshot::{self, ChangeKind, Digest};
use crate::tools::render_plan;

/// Messages since the prompt after which the brief repeats the user's request.
pub(crate) const PIN_TASK_AFTER: usize = 8;
/// Messages after which an unchanged brief is appended again, so it stays near the end.
const REPEAT_AFTER: usize = 12;
/// Most paths listed per section.
const LIST: usize = 20;

/// The last result of one verification command.
#[derive(Clone, Debug)]
pub(crate) struct CheckRun {
    pub cmd: String,
    pub ok: bool,
    /// One line: the first failure, or the end of the output.
    pub detail: String,
    /// Explicitly reported unsuccessful tests, when the framework format exposes them.
    pub failures: Option<usize>,
    /// The workspace change count when it ran; a later change makes the result stale.
    pub at: u64,
    /// Bounded raw output for repair orchestration; the one-line detail is for display.
    pub output: String,
}

/// The task as the brief sees it, sent to the interface after each step.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct TaskState {
    pub request: String,
    pub plan: Vec<crate::tools::Step>,
    pub notes: Vec<crate::tools::Note>,
    pub changed: Vec<crate::snapshot::Change>,
    pub checks: Vec<CheckView>,
    pub checkpoint: Option<usize>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct CheckView {
    pub cmd: String,
    pub ok: bool,
    /// A change came after this run.
    pub stale: bool,
    pub detail: String,
}

/// Runtime state behind the brief. It describes the current task only, so a resumed session
/// starts it fresh and the next brief restates what is known.
#[derive(Default)]
pub(crate) struct Brief {
    pub checks: Vec<CheckRun>,
    /// Calls the user declined, with the reason given.
    pub declined: Vec<String>,
    /// Checkpointed workspace changes so far.
    pub changes: u64,
    /// Digest of each focused file as last shown.
    shown: HashMap<PathBuf, Digest>,
    /// A verified repair needs a compact final turn, not another full paste of every focused file.
    pub suppress_views_once: bool,
    last: Option<Digest>,
    last_at: usize,
}

impl Brief {
    pub fn record_check(&mut self, cmd: &str, ok: bool, output: &str) {
        self.record_check_at(cmd, ok, output, self.changes);
    }

    /// A check that ran after a mutation in the same tool batch belongs to the mutation
    /// generation recorded when that edit completed.
    pub fn record_check_after_mutation(&mut self, cmd: &str, ok: bool, output: &str) {
        self.record_check_at(cmd, ok, output, self.changes);
    }

    fn record_check_at(&mut self, cmd: &str, ok: bool, output: &str, at: u64) {
        let detail = crate::proof::failure_line(output).unwrap_or_else(|| {
            let last = output.lines().rev().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("[exit")).unwrap_or("");
            last.chars().take(160).collect()
        });
        self.checks.retain(|c| c.cmd != cmd);
        self.checks.push(CheckRun {
            cmd: cmd.to_string(),
            ok,
            detail,
            failures: crate::proof::unsuccessful_count(output),
            at,
            output: crate::tools::clip(output, 4_000).to_string(),
        });
        if self.checks.len() > 4 {
            self.checks.remove(0);
        }
    }

    pub fn invalidate_views(&mut self) {
        self.shown.clear();
    }

    pub fn record_decline(&mut self, title: &str, why: &str) {
        let line = if why.trim().is_empty() { format!("`{title}`") } else { format!("`{title}`: \"{}\"", why.trim()) };
        if !self.declined.contains(&line) {
            self.declined.push(line);
        }
    }

    /// A new prompt starts a new task.
    pub fn start_task(&mut self) {
        self.checks.clear();
        self.declined.clear();
        self.last = None;
    }
}

/// Whether a shell command verifies the work (tests, builds, type checks, linters).
pub(crate) fn verifies(cmd: &str) -> bool {
    const WORDS: [&str; 20] = [
        "test",
        "tests",
        "check",
        "build",
        "lint",
        "clippy",
        "tsc",
        "mypy",
        "pyright",
        "ruff",
        "vet",
        "unittest",
        "pytest",
        "jest",
        "vitest",
        "rspec",
        "phpunit",
        "ctest",
        "nextest",
        "typecheck",
    ];
    cmd.split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | ':'))
        .map(|w| w.trim_start_matches('-'))
        .any(|w| WORDS.contains(&w))
}

pub(crate) fn output_shows_failure(text: &str) -> bool {
    use std::sync::LazyLock;

    static EXIT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)^(?:exit:\s*|exit code\s+|exit status\s+)(\d+)\b").unwrap());
    static UNITTEST: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)^failed \((?:failures|errors)=\s*[1-9]\d*\b").unwrap());
    static PYTEST: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^=+ .*\b[1-9]\d*\s+failed\b").unwrap());
    static PYTEST_DETAIL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)^.*===.*\b[1-9]\d*\s+failed\b.*(?:\bpassed\b|\berror\b)").unwrap());
    static CARGO: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^test result:\s*failed\b").unwrap());
    static JEST: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^tests:.*\b[1-9]\d*\s+failed\b").unwrap());
    static NODE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^# fail\s+([1-9]\d*)$").unwrap());
    static MOCHA: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^[1-9]\d*\s+failing\b").unwrap());

    text.lines().any(|line| {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        EXIT.captures(line).and_then(|c| c.get(1)).and_then(|n| n.as_str().parse::<u64>().ok()).is_some_and(|n| n > 0)
            || UNITTEST.is_match(&lower)
            || PYTEST.is_match(line)
            || PYTEST_DETAIL.is_match(line)
            || lower.starts_with("test result: failed")
            || CARGO.is_match(line)
            || JEST.is_match(line)
            || line == "FAIL"
            || line.starts_with("FAIL\t")
            || line.starts_with("--- FAIL:")
            || NODE.is_match(line)
            || MOCHA.is_match(line)
    })
}

impl Agent {
    pub(crate) fn invalidate_file_views(&self) {
        let mut state = self.ctx.state.lock().unwrap();
        let paths: Vec<_> = state.seen.keys().cloned().collect();
        state.force_view.extend(paths);
        drop(state);
        self.brief.lock().unwrap().invalidate_views();
    }

    /// Sends the current task state to the interface (main agent only).
    pub(crate) fn emit_state(&self, host: &mut dyn crate::agent::Host) {
        if self.depth > 0 {
            return;
        }
        let msgs = &self.session.messages;
        let request = msgs.iter().rposition(Message::is_human_prompt).map(|i| msgs[i].words()).unwrap_or_default();
        let (plan, notes) = {
            let st = self.ctx.state.lock().unwrap();
            (st.plan.clone(), st.notes.clone())
        };
        let changed = match (&self.store, self.session.baseline, self.session.checkpoints.iter().rev().find(|c| c.prompt)) {
            (Some(store), Some(now), Some(start)) if start.snap != now => match (store.manifest(start.snap), store.manifest(now)) {
                (Ok(a), Ok(b)) => snapshot::changes(&a, &b),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        let b = self.brief.lock().unwrap();
        let checks = b
            .checks
            .iter()
            .map(|c| CheckView { cmd: c.cmd.clone(), ok: c.ok, stale: c.at < b.changes, detail: c.detail.clone() })
            .collect();
        drop(b);
        let checkpoint = self.session.checkpoints.last().map(|c| c.n);
        host.event(crate::agent::Event::State { state: TaskState { request, plan, notes, changed, checks, checkpoint } });
    }

    /// Text blocks to append to the conversation before the next request.
    pub(crate) fn context_update(&self) -> Result<Vec<String>> {
        let suppress_views = {
            let mut b = self.brief.lock().unwrap();
            std::mem::replace(&mut b.suppress_views_once, false)
        };
        let initial_task = if self.settings.small_model
            && self.session.messages.len() == 1
            && let Some(i) = self.session.messages.iter().rposition(Message::is_human_prompt)
        {
            let request = self.session.messages[i].words();
            let request: String = request.chars().take(1_000).collect();
            {
                let check = crate::agent::requested_check(&request);
                Some((request, check))
            }
        } else {
            None
        };
        // Decide deferral before reading views: file_views records what it emits, so discarded
        // first views must not poison the shown digest cache.
        let deferred_views =
            initial_task.as_ref().is_some_and(|(_, check)| check.is_some()) && !self.ctx.state.lock().unwrap().focus.is_empty();
        let mut out = if suppress_views || deferred_views { Vec::new() } else { self.file_views() };
        // File evidence is appended after the prompt in the same user message. Small models are
        // strongly recency-biased, so restate the task after that evidence on the first turn;
        // otherwise they often treat the pasted file itself as the thing to explain or re-read.
        if let Some((request, check)) = initial_task {
            // When the user names a verification command, running it is the first evidence-gathering
            // step. Keep the focus set for repair, but do not pay a large first prefill for file
            // contents that may be irrelevant until the failure is known.
            let first = check.map_or_else(
                || "Act on this task now.".into(),
                |cmd| match self.settings.interface {
                    crate::adaptive::Interface::PlainAction => {
                        format!("Your first action is exactly `ACTION: shell` with `COMMAND: {cmd}`. Do not read, edit, or explain first.")
                    }
                    _ => format!("Your first action is exactly one native `shell` tool call with command `{cmd}`. Do not read, edit, or explain first."),
                },
            );
            let evidence = if deferred_views {
                "The relevant files are already focused for repair; do not read them before this first check."
            } else {
                "The file views above are current; do not re-read them."
            };
            out.push(format!("[Eviq] Task reminder (the user's words): {request}\n{first} {evidence}"));
        }
        if let Some(brief) = self.render_brief()? {
            let digest = Digest::of(brief.as_bytes());
            let mut b = self.brief.lock().unwrap();
            let len = self.session.messages.len();
            if b.last != Some(digest) || len.saturating_sub(b.last_at) >= REPEAT_AFTER {
                b.last = Some(digest);
                b.last_at = len;
                out.push(brief);
            }
        }
        Ok(out)
    }

    /// Focused files whose content differs from what the model last saw or wrote.
    fn file_views(&self) -> Vec<String> {
        let mut st = self.ctx.state.lock().unwrap();
        let mut b = self.brief.lock().unwrap();
        let mut out = Vec::new();
        let mut remaining = crate::tools::FOCUS_BUDGET;
        let focus: Vec<String> = st.focus.iter().cloned().collect();
        for rel in focus {
            let path = self.ctx.path(&rel);
            let read = self.ctx.attachment(&rel, remaining).and_then(|bytes| {
                if crate::tools::is_binary(&bytes) {
                    bail!("binary file");
                }
                Ok(String::from_utf8(bytes)?)
            });
            let raw = match read {
                Ok(raw) => raw,
                Err(e) => {
                    out.push(format!("<eviq-file path=\"{rel}\">\nUnreadable ({e}); dropped from focus.\n</eviq-file>"));
                    st.focus.remove(&rel);
                    st.seen.remove(&path);
                    st.force_view.remove(&path);
                    b.shown.remove(&path);
                    continue;
                }
            };
            remaining -= raw.len() as u64;
            let digest = Digest::of(raw.as_bytes());
            let forced = st.force_view.contains(&path);
            if !forced && (st.seen.get(&path) == Some(&digest) || b.shown.get(&path) == Some(&digest)) {
                continue;
            }
            st.force_view.remove(&path);
            b.shown.insert(path.clone(), digest);
            let text = redact::redact(&raw);
            let lines = text.lines().count();
            if text != raw {
                st.seen.remove(&path);
                out.push(format!("<eviq-file path=\"{rel}\" lines=\"{lines}\" redacted>\n{text}\n</eviq-file>"));
                continue;
            }
            st.seen.insert(path, digest);
            let body = crate::anchor::render(1, text.lines());
            out.push(format!("<eviq-file path=\"{rel}\" lines=\"{lines}\">\n{}\n</eviq-file>", body.trim_end()));
        }
        out
    }

    fn render_brief(&self) -> Result<Option<String>> {
        let mut s = String::new();
        let msgs = &self.session.messages;
        if let Some(i) = msgs.iter().rposition(Message::is_human_prompt)
            && msgs.len() - i > PIN_TASK_AFTER
        {
            let _ = writeln!(s, "Request (the user's words): {}", msgs[i].words().trim());
            let added: Vec<String> = msgs[i + 1..]
                .iter()
                .flat_map(|m| {
                    m.blocks.iter().filter_map(|b| match b {
                        Block::Text { text } => {
                            text.strip_prefix("[Eviq] The user added while you worked: ").map(str::trim).map(str::to_string)
                        }
                        _ => None,
                    })
                })
                .collect();
            if !added.is_empty() {
                let _ = writeln!(s, "Added while you worked: {}", added.join(" / "));
            }
        }
        if msgs.len() > PIN_TASK_AFTER {
            for (name, text) in self.settings.ecosystem.instructions(self.root()) {
                let body = crate::tools::clip(text.trim(), 1_600);
                let _ = writeln!(s, "Project rules (exact text from {name}; not a summary):\n{body}");
            }
        }
        let st = self.ctx.state.lock().unwrap();
        if !st.plan.is_empty() {
            let _ = write!(s, "Plan:\n{}", render_plan(&st.plan));
        }
        if !st.notes.is_empty() {
            s.push_str("Notes:\n");
            for (i, n) in st.notes.iter().enumerate() {
                let _ = writeln!(s, "{}. [{}] {}", i + 1, n.kind, n.text);
            }
        }
        let seen: Vec<(PathBuf, Digest)> =
            st.seen.iter().filter(|(p, _)| !st.focus.contains(&self.ctx.rel(p))).map(|(p, d)| (p.clone(), *d)).collect();
        drop(st);
        if let (Some(store), Some(now)) = (&self.store, self.session.baseline) {
            let manifest = store.manifest(now)?;
            if let Some(start) = self.session.checkpoints.iter().rev().find(|c| c.prompt).map(|c| c.snap)
                && start != now
            {
                let changes = snapshot::changes(&store.manifest(start)?, &manifest);
                if !changes.is_empty() {
                    let shown: Vec<String> = changes
                        .iter()
                        .take(LIST)
                        .map(|c| {
                            let mark = match c.kind {
                                ChangeKind::Added => 'A',
                                ChangeKind::Modified => 'M',
                                ChangeKind::Deleted => 'D',
                            };
                            format!("{mark} {}", c.path)
                        })
                        .collect();
                    let more = if changes.len() > LIST { format!(", and {} more", changes.len() - LIST) } else { String::new() };
                    let _ = writeln!(s, "Changed in this task: {}{more}", shown.join(", "));
                    let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
                    let tests = crate::index::tests_for(self.root(), &paths);
                    if !tests.is_empty() {
                        let _ = writeln!(s, "Tests that mention what changed (run them before you finish): {}", tests.join(", "));
                    }
                }
            }
            let mut stale: Vec<String> = seen
                .iter()
                .filter_map(|(p, d)| {
                    let rel = self.ctx.rel(p);
                    match manifest.get(&rel) {
                        Some(e) if e.hash == *d => None,
                        Some(_) => Some(rel),
                        None => Some(format!("{rel} (deleted)")),
                    }
                })
                .collect();
            stale.sort();
            stale.truncate(LIST);
            if !stale.is_empty() {
                let _ = writeln!(s, "Changed since you read them (re-read before editing): {}", stale.join(", "));
            }
        }
        let b = self.brief.lock().unwrap();
        if !b.checks.is_empty() {
            s.push_str("Checks:\n");
            for c in &b.checks {
                let result = if c.ok { "passed" } else { "failed" };
                let when = if c.at < b.changes { " (before the latest change)" } else { "" };
                let detail = if c.ok || c.detail.is_empty() { String::new() } else { format!(": {}", c.detail) };
                let _ = writeln!(s, "- `{}` {result}{when}{detail}", c.cmd);
            }
        }
        if !b.declined.is_empty() {
            let _ = writeln!(s, "Declined by the user (do not retry without asking): {}", b.declined.join("; "));
        }
        if s.is_empty() {
            return Ok(None);
        }
        Ok(Some(format!(
            "<eviq-brief>\nEviq keeps this from the workspace and from what actually ran; trust it over your memory of earlier output.\n{s}</eviq-brief>"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_commands_are_recognized() {
        for c in ["cargo test -q", "npm run build", "python3 -m unittest discover", "node --test", "cd web && pnpm lint", "go vet ./..."] {
            assert!(verifies(c), "{c}");
        }
        for c in ["ls -la", "git status", "echo testing", "mkdir build-out"] {
            assert!(!verifies(c), "{c}");
        }
    }

    #[test]
    fn output_failure_detection_uses_only_nonzero_summary_lines() {
        for output in [
            "EXIT:1",
            "exit code 2",
            "exit status 3",
            "FAILED (failures=2)",
            "FAILED (errors=1)",
            "=================== 2 failed, 4 passed in 0.10s ===================",
            "=================== 1 failed ===================",
            "test result: FAILED. 4 passed; 1 failed",
            "Tests: 1 failed, 2 total",
            "--- FAIL: TestThing (0.00s)",
            "FAIL\tpackage/example",
            "FAIL",
            "# fail 1",
            "2 failing",
        ] {
            assert!(output_shows_failure(output), "{output}");
        }

        for output in [
            "Ran 4 tests\nOK",
            "EXIT:0\nexit code 0\nexit status 0",
            "test result: ok. 4 passed; 0 failed",
            "=================== 0 failed, 4 passed in 0.10s ===================",
            "Tests: 0 failed, 2 total",
            "# fail 0",
            "def test_fail_on_error():",
            "text says 2 tests failed but is not a summary",
        ] {
            assert!(!output_shows_failure(output), "{output}");
        }
    }
}
