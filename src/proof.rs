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
    /// The check fails without the task's code changes and passes with them.
    Shown,
    /// The check passes even with the task's code changes reverted; the paths reverted.
    NotShown(Vec<String>),
    /// Nothing to prove, or the check cannot run in a private copy.
    Skipped(String),
}

impl Agent {
    pub(crate) async fn check(&self, cmd: &str, evidence: &mut Evidence, host: &mut dyn Host) -> String {
        let o = self.call("shell", json!({"command": cmd, "timeout": 300})).await;
        host.event(Event::Notice { text: format!("check: {}", o.summary) });
        *evidence = if o.error { Evidence::CheckFailed } else { Evidence::Clear };
        let status = if o.error { format!("failed:\n{}", clip(&o.content, 12_000)) } else { "passed.".into() };
        format!("[Eviq] The project check `{cmd}` {status}")
    }

    /// Runs `cmd` in a private copy of the workspace with this task's non-test changes reverted,
    /// then with them restored. The workspace itself is never touched.
    pub(crate) async fn prove(&self, cmd: &str) -> Result<Proof> {
        let Some(store) = &self.store else { return Ok(Proof::Skipped("no workspace store".into())) };
        let Some(start) = self.session.checkpoints.iter().rev().find(|c| c.prompt) else {
            return Ok(Proof::Skipped("no task checkpoint".into()));
        };
        let (base, (_, now)) = (store.manifest(start.snap)?, store.snapshot()?);
        let code: Vec<String> = store::changes(&base, &now).into_iter().map(|c| c.path).filter(|p| !is_test(p)).collect();
        if code.is_empty() {
            return Ok(Proof::Skipped("no code changed".into()));
        }
        let mut without: Manifest = now.clone();
        for p in &code {
            match base.get(p) {
                Some(e) => without.insert(p.clone(), *e),
                None => without.remove(p),
            };
        }
        let dir = tempfile::Builder::new().prefix("eviq-proof-").tempdir()?;
        crate::race::copy_tree(self.root(), dir.path()).await?;
        let copy = store.fork(dir.path());
        let ctx =
            Ctx { root: dir.path().to_path_buf(), state: Default::default(), cancel: self.ctx.cancel.clone(), jobs: Default::default() };
        let shell = self.tools.get("shell").ok_or_else(|| anyhow::anyhow!("no shell tool"))?;
        let input = json!({"command": cmd, "timeout": 300});
        copy.restore_from(&now, &without)?;
        if !shell.run(input.clone(), &ctx).await.is_ok_and(|o| o.error) {
            return Ok(Proof::NotShown(code));
        }
        copy.restore_from(&without, &now)?;
        Ok(match shell.run(input, &ctx).await {
            Ok(o) if !o.error => Proof::Shown,
            _ => Proof::Skipped("the check does not pass in a private copy of the workspace".into()),
        })
    }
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
