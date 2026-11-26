//! Completion evidence. A task is done only when the configured project check has passed since
//! the last change, and, when the task changed code, the check fails with that code reverted:
//! a check that passes either way does not show the change works.

use anyhow::Result;
use serde_json::json;

use crate::agent::{Agent, Event, Host};
use crate::store::{self, Manifest};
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

impl Agent {
    pub(crate) async fn check(&self, cmd: &str, evidence: &mut Evidence, host: &mut dyn Host) -> String {
        let o = self.call("shell", json!({"command": cmd, "timeout": 300})).await;
        host.event(Event::Notice { text: format!("check: {}", o.summary) });
        *evidence = if o.error { Evidence::CheckFailed } else { Evidence::Clear };
        let missing = o.summary.contains("→ exit 127 ") || o.summary.contains("→ exit 126 ");
        let status = match (o.error, missing) {
            (false, _) => "passed.".into(),
            (true, false) => format!("failed:\n{}", clip(&o.content, if self.settings.small_model { 3_500 } else { 12_000 })),
            (true, true) => format!(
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
        let changed: Vec<String> = store::changes(&base, &now).into_iter().map(|c| c.path).collect();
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
        let dir = tempfile::Builder::new().prefix("eviq-proof-").tempdir()?;
        crate::race::copy_tree(self.root(), dir.path()).await?;
        let copy = store.fork(dir.path());
        let ctx = Ctx {
            root: dir.path().to_path_buf(),
            state: Default::default(),
            cancel: self.ctx.cancel.clone(),
            jobs: Default::default(),
            small: false,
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
fn hunks(store: &store::Store, base: &Manifest, now: &Manifest, code: &[String]) -> Result<Vec<(String, String, String, String)>> {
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
    use crate::model::Block;
    use serde_json::json;

    fn say(text: &str) -> Block {
        Block::Text { text: text.into() }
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
}
