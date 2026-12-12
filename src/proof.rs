//! Completion evidence. A task is done only when the configured project check has passed since
//! the last change, and, when the task changed code, the check fails with that code reverted:
//! a check that passes either way does not show the change works.

use anyhow::Result;
use serde_json::json;

use crate::agent::{Agent, Event, Host};
use crate::snapshot::{self, Manifest};
use crate::tools::{Ctx, clip};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Evidence {
    Clear,
    NeedsCheck,
    CheckFailed,
}

pub(crate) enum Proof {
    /// The check fails without the task's code changes and passes with them; the changed line
    /// ranges it still passes without, each undone alone.
    Shown(Vec<String>),
    /// The check passes even with the task's code changes reverted; the paths reverted.
    NotShown(Vec<String>),
    Skipped,
}

/// What Eviq itself can state at completion, from snapshots and its own tool executions: the
/// files this task changed, and whether the passing check proves they work. Nothing here is the
/// model's say-so.
pub(crate) struct Receipt {
    pub changed: Vec<String>,
    pub proof: Proof,
}

/// The first failure in test output as one line (`name: detail`), for the task brief.
pub(crate) fn failure_line(out: &str) -> Option<String> {
    let text = first_failure(out)?;
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).map(str::trim);
    Some(match (field("First failing test: "), field("Failure: ")) {
        (Some(name), Some(detail)) => format!("{name}: {detail}"),
        (Some(name), None) => name.to_string(),
        _ => text.lines().next().unwrap_or("").to_string(),
    })
}

fn unrepr(s: &str) -> &str {
    let q = s.chars().next().unwrap_or('\0');
    if matches!(q, '\'' | '"') && s.len() >= 2 && s.ends_with(q) { &s[1..s.len() - 1] } else { s }
}

fn semantic_delta(actual: &str, required: &str) -> Option<String> {
    let (a, r) = (unrepr(actual), unrepr(required));
    let quoted = |s: &str| s.len() >= 2 && (s.starts_with('\'') && s.ends_with('\'') || s.starts_with('"') && s.ends_with('"'));
    if !quoted(actual) && !quoted(required) {
        return None;
    }
    if a == format!("\"{r}\"") || a == format!("'{r}'") || r == format!("\"{a}\"") || r == format!("'{a}'") {
        return Some(
            "one operand is exactly the other still wrapped in quote characters; use the test source to identify the produced value, and remove wrappers only after quote-aware scanning".into(),
        );
    }
    if !r.is_empty()
        && a.len() > r.len()
        && let Some(at) = a.find(r)
    {
        let prefix = &a[..at];
        let suffix = &a[at + r.len()..];
        return Some(format!(
            "the required operand appears inside the actual operand; extra prefix `{prefix}` and suffix `{suffix}` are not part of the required result"
        ));
    }
    None
}

/// Produced/required assertion operands in framework output, in failure order.
pub(crate) fn assertion_pairs(out: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = out.lines().collect();
    let mut pairs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if !(t.starts_with("FAIL: ") || t.starts_with("ERROR: ")) {
            continue;
        }
        for l in lines.iter().skip(i + 1).take(16) {
            let x = l.trim();
            if x.starts_with("FAIL: ") || x.starts_with("ERROR: ") {
                break;
            }
            if let Some(rest) = x.strip_prefix("AssertionError:").and_then(|r| r.trim().split_once(" != ")) {
                pairs.push((rest.0.trim().to_string(), rest.1.trim().to_string()));
                break;
            }
        }
    }
    pairs
}

/// Unsuccessful tests in framework output, when the format exposes them as explicit blocks.
pub(crate) fn unsuccessful_count(out: &str) -> Option<usize> {
    use std::sync::LazyLock;
    static HEADER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(?:FAIL|ERROR): (?:\S+ \([^)]*\)(?: \([^)]*\))?|/[^\s]+)$").unwrap());
    let count = out.lines().map(str::trim_start).filter(|l| HEADER.is_match(l)).count();
    (count > 0).then_some(count)
}

pub(crate) fn pytest_reported_failures(out: &str) -> bool {
    static FAILED: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^=+ [1-9][0-9]* failed(?:, [0-9]+ [a-z]+)* in [0-9.]+s =+$").unwrap());
    out.lines().next_back().is_some_and(|line| line.starts_with("[exit 1, ")) && out.lines().any(|line| FAILED.is_match(line.trim()))
}

/// Machine-actionable failures in common test output, compacted for small models.
fn first_failure(out: &str) -> Option<String> {
    let lines: Vec<&str> = out.lines().collect();
    let mut blocks: Vec<(String, String)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let Some(raw_name) = t.strip_prefix("FAIL: ").or_else(|| t.strip_prefix("ERROR: ")) else { continue };
        let name = raw_name.split_whitespace().next().unwrap_or(raw_name).to_string();
        let mut detail = String::new();
        for l in lines.iter().skip(i + 1).take(16) {
            let x = l.trim();
            if x.starts_with("FAIL: ") || x.starts_with("ERROR: ") {
                break;
            }
            if x.starts_with("AssertionError") || x.starts_with("assertion") || x.starts_with("panicked") {
                detail = x.chars().take(160).collect::<String>();
                if let Some(rest) = x.strip_prefix("AssertionError:").and_then(|r| r.trim().split_once(" != ")) {
                    let delta = semantic_delta(rest.0.trim(), rest.1.trim()).map(|d| format!("; semantic delta: {d}")).unwrap_or_default();
                    detail = format!("actual value produced: {}; value required by test: {}{delta}", rest.0.trim(), rest.1.trim());
                }
                break;
            }
            if x.split([':', '(']).next().and_then(|name| name.rsplit('.').next()).is_some_and(|name| {
                name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && (name.ends_with("Error") || name.ends_with("Exception"))
            }) {
                detail = x.chars().take(160).collect::<String>();
            }
        }
        if detail.is_empty() {
            detail = "no assertion detail captured".into();
        }
        blocks.push((name, detail));
    }
    if !blocks.is_empty() {
        let names = blocks.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ");
        let (first, detail) = &blocks[0];
        let mut out = format!("Failing tests: {names}\nFirst failing test: {first}\nFailure: {detail}");
        if blocks.len() > 1 {
            out.push_str("\nOther failing expectations:");
            for (name, detail) in blocks.iter().skip(1).take(4) {
                out.push_str(&format!("\n- {name}: {detail}"));
            }
        }
        return Some(out);
    }
    for line in lines {
        let t = line.trim();
        if t.starts_with('✖') || t.starts_with("not ok") || (t.starts_with("test ") && t.ends_with("FAILED")) {
            return Some(format!("First failing test: {}", t.chars().take(180).collect::<String>()));
        }
    }
    None
}

fn failure_source(out: &str, root: &std::path::Path) -> Option<String> {
    let lines: Vec<&str> = out.lines().collect();
    let fail = lines.iter().position(|l| l.trim().starts_with("FAIL: "))?;
    let end = lines.iter().skip(fail + 1).position(|l| l.trim().starts_with("FAIL: ")).map(|n| fail + 1 + n).unwrap_or(lines.len());
    for line in &lines[fail..end] {
        let t = line.trim();
        if !t.starts_with("File \"") {
            continue;
        }
        let path_end = t[6..].find('"')? + 6;
        let path = std::path::Path::new(&t[6..path_end]);
        let line_no = t.split("line ").nth(1)?.split(',').next()?.trim().parse::<usize>().ok()?;
        let path = if path.is_absolute() { path.to_path_buf() } else { root.join(path) };
        if !path.starts_with(root) {
            continue;
        }
        let text = std::fs::read_to_string(path).ok()?;
        let lines: Vec<&str> = text.lines().collect();
        let start = line_no.saturating_sub(5).max(1);
        let end = (line_no + 3).min(lines.len());
        let mut excerpt = String::from("Failing test source:");
        for n in start..=end {
            if let Some(src) = lines.get(n - 1) {
                excerpt.push_str(&format!("\n{n}: {}", crate::redact::redact(src)));
            }
        }
        return Some(excerpt);
    }
    None
}

impl Agent {
    pub(crate) async fn check(&self, cmd: &str, evidence: &mut Evidence, host: &mut dyn Host) -> String {
        let o = self.call("shell", json!({"command": cmd, "timeout": 300})).await;
        let ok = !o.error && !crate::brief::output_shows_failure(&o.content);
        self.brief.lock().unwrap().record_check(cmd, ok, &o.content);
        host.event(Event::Notice { text: format!("check: {}", o.summary) });
        *evidence = if ok { Evidence::Clear } else { Evidence::CheckFailed };
        let missing = o.summary.contains("→ exit 127 ") || o.summary.contains("→ exit 126 ");
        let status = match (ok, missing) {
            (true, _) => "passed.".into(),
            (false, false) => {
                let body = clip(&o.content, if self.settings.small_model { 2_000 } else { 12_000 });
                match (self.settings.small_model, first_failure(&o.content)) {
                    (true, Some(first)) if first.contains("actual value produced") => {
                        let source = failure_source(&o.content, self.root()).map(|s| format!("\n{s}")).unwrap_or_default();
                        format!("failed. {first}{source}")
                    }
                    (true, Some(first)) => format!(
                        "failed. {first}
Raw output:
{body}"
                    ),
                    _ => format!("failed:\n{body}"),
                }
            }
            (false, true) => format!(
                "could not run: the shell could not find or execute its command. This is the environment, not the code: \
                 do not edit code for it; tell the user what is missing.\n{}",
                clip(&o.content, 2_000)
            ),
        };
        format!("[Eviq] The project check `{cmd}` {status}")
    }

    /// Compares the workspace now to when this task began, and, when `cmd` is given, runs it in a
    /// private copy with the task's non-test changes reverted, then with them restored. The
    /// workspace itself is never touched.
    pub(crate) async fn verify(&self, cmd: Option<&str>) -> Result<Receipt> {
        let Some(store) = &self.store else { return Ok(Receipt { changed: vec![], proof: Proof::Skipped }) };
        let Some(start) = self.session.checkpoints.iter().rev().find(|c| c.prompt) else {
            return Ok(Receipt { changed: vec![], proof: Proof::Skipped });
        };
        let (base, (_, now)) = (store.manifest(start.snap)?, store.snapshot()?);
        let changed: Vec<String> = snapshot::changes(&base, &now).into_iter().map(|c| c.path).collect();
        let code: Vec<String> = changed.iter().filter(|p| !is_test(p)).cloned().collect();
        let Some(cmd) = cmd else { return Ok(Receipt { changed, proof: Proof::Skipped }) };
        if code.is_empty() {
            return Ok(Receipt { changed, proof: Proof::Skipped });
        }
        let mut without: Manifest = now.clone();
        for p in &code {
            match base.get(p.as_str()) {
                Some(e) => without.insert(p.clone(), *e),
                None => without.remove(p),
            };
        }
        let dir = crate::race::WorkspaceCopy::create(self.session.dir.as_deref(), "proof", "eviq-proof-")?;
        crate::race::copy_tree(self.root(), dir.path()).await?;
        let root = crate::snapshot::canonical_root(dir.path());
        let copy = store.fork(&root);
        let ctx = Ctx {
            root,
            alias_root: None,
            session_id: self.ctx.session_id.clone(),
            state: Default::default(),
            cancel: self.ctx.cancel.clone(),
            jobs: Default::default(),
            small: false,
            home: None,
            project: None,
        };
        let shell = self.tools.get("shell").ok_or_else(|| anyhow::anyhow!("no shell tool"))?;
        let input = json!({"command": cmd, "timeout": 300});
        copy.restore_from(&now, &without)?;
        if !shell.run(input.clone(), &ctx).await.is_ok_and(|o| o.error) {
            return Ok(Receipt { changed, proof: Proof::NotShown(code) });
        }
        copy.restore_from(&without, &now)?;
        if !shell.run(input.clone(), &ctx).await.is_ok_and(|o| !o.error) {
            return Ok(Receipt { changed, proof: Proof::Skipped });
        }
        let hunks = hunks(store, &base, &now, &code)?;
        let mut uncovered = Vec::new();
        if hunks.len() + code.len() > 2 {
            for (path, label, undone, current) in hunks.into_iter().take(MAX_HUNKS) {
                let file = dir.path().join(&path);
                std::fs::write(&file, undone)?;
                if shell.run(input.clone(), &ctx).await.is_ok_and(|o| !o.error) {
                    uncovered.push(label);
                }
                std::fs::write(&file, current)?;
            }
        }
        Ok(Receipt { changed, proof: Proof::Shown(uncovered) })
    }
}

/// Hunks probed one at a time; each costs one check run.
const MAX_HUNKS: usize = 8;

/// Each changed hunk of the modified text files in `code`: its path, a `path:lines` label, the
/// file with only that hunk undone, and the file as it is now.
fn hunks(store: &snapshot::Store, base: &Manifest, now: &Manifest, code: &[String]) -> Result<Vec<(String, String, String, String)>> {
    let mut out = Vec::new();
    for p in code {
        let (Some(b), Some(n)) = (base.get(p), now.get(p)) else { continue };
        let (Ok(old), Ok(new)) = (String::from_utf8(store.get(b.hash)?), String::from_utf8(store.get(n.hash)?)) else { continue };
        let diff = similar::TextDiff::from_lines(&old, &new);
        let (was, is): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
        for group in diff.grouped_ops(0) {
            let undone: String = diff
                .ops()
                .iter()
                .flat_map(|op| if group.contains(op) { &was[op.old_range()] } else { &is[op.new_range()] })
                .copied()
                .collect();
            let lines = group[0].new_range().start..group[group.len() - 1].new_range().end;
            let label = match lines.len() {
                0 => format!("{p}: lines removed after {}", lines.start),
                1 => format!("{p}:{}", lines.end),
                _ => format!("{p}:{}-{}", lines.start + 1, lines.end),
            };
            out.push((p.clone(), label, undone, new.clone()));
        }
    }
    Ok(out)
}

/// Whether `path` holds tests rather than the code they exercise.
pub(crate) fn is_test(path: &str) -> bool {
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = name.split('.').next().unwrap_or(name);
    dirs.split('/').any(|d| matches!(d, "test" | "tests" | "spec" | "specs" | "__tests__" | "testdata"))
        || stem.starts_with("test_")
        || ["_test", "_spec", "Test", "Tests", "Spec"].iter().any(|s| stem.ends_with(s))
        || name.contains(".test.")
        || name.contains(".spec.")
}

#[cfg(test)]
mod tests {
    use crate::agent::Event;
    use crate::agent::tests::{Recorder, agent};
    use crate::message::Block;
    use serde_json::json;

    fn say(text: &str) -> Block {
        Block::Text { text: text.into() }
    }

    #[test]
    fn pytest_assertion_failures_are_distinct_from_execution_errors() {
        assert!(super::pytest_reported_failures("======== 17 failed, 3 passed in 0.08s ========\n\n[exit 1, 0.4s]"));
        assert!(!super::pytest_reported_failures("pytest: command not found\n[exit 127, 0.1s]"));
        assert!(!super::pytest_reported_failures("======== 1 error in 0.03s ========\n[exit 2, 0.2s]"));
    }

    #[tokio::test]
    async fn a_covering_check_proves_the_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = agent(
            dir.path(),
            vec![vec![crate::agent::tests::tool("1", "write", json!({"path": "new.txt", "content": "two\n"}))], vec![say("done")]],
        );
        a.settings.check = Some("test -s new.txt".into());
        let mut host = Recorder::default();
        a.prompt("create it", &mut host).await.unwrap();
        assert!(host.events.iter().any(|e| matches!(e, Event::Notice { text } if text.starts_with("Fix proved"))));
    }

    #[tokio::test]
    async fn a_check_that_cannot_run_is_reported_as_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = agent(dir.path(), vec![vec![say("done")], vec![say("node is not installed")]]);
        a.settings.check = Some("no-such-tool-eviq --test".into());
        assert!(a.prompt("fix it", &mut Recorder::default()).await.is_err());
        let seen = crate::agent::tests::script(&a).seen.lock().unwrap();
        assert!(seen.iter().any(|r| r.messages.last().unwrap().text().contains("This is the environment, not the code")));
    }

    #[tokio::test]
    async fn hunks_the_check_passes_without_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool("1", "read", json!({"path": "f.txt"}))],
                vec![crate::agent::tests::tool("2", "write", json!({"path": "f.txt", "content": "A\nb\nc\nd\nE\n"}))],
                vec![say("done")],
            ],
        );
        std::fs::write(a.root().join("f.txt"), "a\nb\nc\nd\ne\n").unwrap();
        a.settings.check = Some("grep -q A f.txt".into());
        let mut host = Recorder::default();
        a.prompt("change it", &mut host).await.unwrap();
        let proved = host.events.iter().find_map(|e| match e {
            Event::Notice { text } if text.starts_with("Fix proved") => Some(text.clone()),
            _ => None,
        });
        assert!(proved.as_deref().is_some_and(|t| t.contains("f.txt:5") && !t.contains("f.txt:1")), "{proved:?}");
    }

    #[tokio::test]
    async fn a_check_blind_to_the_change_is_sent_back_once_then_reported_unproven() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = agent(
            dir.path(),
            vec![
                vec![crate::agent::tests::tool("1", "write", json!({"path": "new.txt", "content": "two\n"}))],
                vec![say("done")],
                vec![say("the check is final")],
            ],
        );
        a.settings.check = Some("true".into());
        let mut host = Recorder::default();
        a.prompt("create it", &mut host).await.unwrap();
        let notes: Vec<String> = host
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(notes.iter().any(|n| n.starts_with("Unproven")), "{notes:?}");
        let asks = crate::agent::tests::script(&a)
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.messages.last().unwrap().text().contains("passes even with your changes"))
            .count();
        assert_eq!(asks, 1, "the model is pushed toward a covering check exactly once");
    }
    #[test]
    fn small_failure_summary_keeps_other_expectations() {
        let out = "FAIL: test_one (t.T)\n----\nAssertionError: 'a' != 'b'\n\nFAIL: test_two (t.T)\n----\nAssertionError: 'c' != 'd'\n";
        let got = super::first_failure(out).unwrap();
        assert!(got.contains("First failing test: test_one"), "{got}");
        assert!(got.contains("test_two: actual value produced: 'c'; value required by test: 'd'"), "{got}");
    }

    #[test]
    fn unittest_assertions_become_oracle_ready_values() {
        let out = "======================================================================\nFAIL: test_hash_inside_quotes_is_kept (test_ini.TestIni.test_hash_inside_quotes_is_kept)\n----------------------------------------------------------------------\nTraceback (most recent call last):\n  File \"/tmp/x/tests/test_ini.py\", line 25, in test_hash_inside_quotes_is_kept\n    self.assertEqual(doc[\"a\"][\"color\"], \"#fff\")\nAssertionError: '\"#fff\" # fallback' != '#fff'\n\nFAIL: test_inline_comments_are_stripped (test_ini.TestIni.test_inline_comments_are_stripped)\n----------------------------------------------------------------------\nTraceback (most recent call last):\nAssertionError: 'v  # the real comment' != 'v'\n";
        let got = super::failure_line(out).unwrap();
        assert!(got.contains("actual value produced: '\"#fff\" # fallback'; value required by test: '#fff'"), "{got}");
        assert!(!got.contains("======================================================================"), "{got}");
    }
}
