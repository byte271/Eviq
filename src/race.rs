//! `/race N <prompt>`: N independent attempts at one prompt, each in a private copy of the
//! workspace, run concurrently and ranked by the project check. The user adopts one; its changes
//! land in the real workspace as a single rewindable step.

use std::fs;
use std::path::Path;

use anyhow::{Result, bail};

use crate::agent::Agent;
use crate::cancel::Cancel;
use crate::policy::{Mode, Policy};
use crate::session::Session;
use crate::snapshot::{self, Change, Manifest, Store};
use crate::subagent::Confined;

pub struct Attempt {
    pub n: usize,
    source: Store,
    before: Manifest,
    after: Manifest,
    pub changes: Vec<Change>,
    pub added: usize,
    pub removed: usize,
    pub checked: bool,
    pub report: String,
    pub error: Option<String>,
    _dir: tempfile::TempDir,
}

impl Attempt {
    /// Completed attempts first, then real changes, then the smallest diff.
    fn rank(&self) -> (bool, bool, usize) {
        (self.error.is_some(), self.changes.is_empty(), self.added + self.removed)
    }

    pub fn versions(&self, path: &str) -> Result<(Vec<u8>, Vec<u8>)> {
        let read = |m: &Manifest| m.get(path).map(|e| self.source.get(e.hash)).transpose().map(Option::unwrap_or_default);
        Ok((read(&self.before)?, read(&self.after)?))
    }

    pub fn apply(&self, dest: &Store) -> Result<()> {
        if let Some(e) = &self.error {
            bail!("Cannot adopt an incomplete attempt: {e}");
        }
        dest.merge(&self.source, &self.before, &self.after)?;
        Ok(())
    }
}

/// What each Eviq Max attempt is told on top of the user's request.
fn brief(k: usize, n: usize, prompt: &str) -> String {
    let angle = if k == 1 {
        "Take the most direct sound approach."
    } else {
        "The other attempts take the most direct approach, so where a genuinely different sound approach exists, take it."
    };
    format!(
        "[Eviq Max: attempt {k} of {n}, running in parallel in a private copy of the workspace. Token cost is no object; \
         quality is. Start `explore` subagents in parallel for independent questions, make the change, verify it, then \
         have the `review` role check it and keep fixing until it approves. {angle}]\n\n{prompt}"
    )
}

/// Runs `n` attempts concurrently and returns them best first. `done` is told about each as it finishes.
/// `max` turns each attempt into a full team (Eviq Max): subagents start without asking and the step
/// budget doubles.
pub async fn run(
    main: &Agent,
    n: usize,
    prompt: &str,
    max: bool,
    cancel: &Cancel,
    done: &(dyn Fn(&Attempt) + Sync),
) -> Result<Vec<Attempt>> {
    if main.policy.mode == Mode::Plan {
        bail!("Race attempts cannot run in read-only plan mode.");
    }
    let attempts = (1..=n).map(|k| async move {
        let task = if max { brief(k, n, prompt) } else { prompt.to_string() };
        let a = attempt(main, k, &task, max, cancel).await;
        if let Ok(a) = &a {
            done(a);
        }
        a
    });
    let mut out = futures_util::future::join_all(attempts).await.into_iter().collect::<Result<Vec<_>>>()?;
    out.sort_by_key(Attempt::rank);
    Ok(out)
}

async fn attempt(main: &Agent, n: usize, prompt: &str, max: bool, cancel: &Cancel) -> Result<Attempt> {
    let dir = tempfile::Builder::new().prefix("eviq-race-").tempdir()?;
    let ws = dir.path().join("ws");
    fs::create_dir(&ws)?;
    copy_tree(main.root(), &ws).await?;
    let store = Store::open(&ws, &dir.path().join("data"))?;
    let (_, before) = store.snapshot()?;
    let mut settings = main.settings.clone();
    if max {
        settings.ask_subagents = false;
        settings.max_steps *= 2;
    }
    settings.system = settings.system.replace(&main.root().display().to_string(), &ws.display().to_string());
    let mut agent = Agent::new(
        main.provider.clone(),
        store,
        Session::create(&dir.path().join("sessions"), &ws)?,
        Policy::new(crate::subagent::worker_mode(main.policy.mode, true), []),
        settings,
    );
    agent.completion_proof = false;
    agent.tools = main.tools.for_worker(true);
    agent.roles = main.roles.clone();
    let mine = agent.arm();
    let (parent, child) = (cancel.clone(), mine.clone());
    let relay = tokio::spawn(async move {
        parent.fired().await;
        child.fire();
    });
    let result = agent.prompt(prompt, &mut Confined).await;
    relay.abort();
    let report = agent.session.messages.last().map(|m| m.text()).unwrap_or_default().trim().to_string();
    let source = agent.store.take().unwrap();
    let (_, after) = source.snapshot()?;
    let mut a = Attempt {
        n,
        changes: snapshot::changes(&before, &after),
        source,
        before,
        after,
        added: 0,
        removed: 0,
        checked: result.is_ok() && main.settings.check.is_some(),
        report,
        error: result.err().map(|e| format!("{e:#}")),
        _dir: dir,
    };
    for c in &a.changes {
        let (old, new) = a.versions(&c.path)?;
        if let (Ok(old), Ok(new)) = (std::str::from_utf8(&old), std::str::from_utf8(&new)) {
            let (add, remove) = crate::tools::line_delta(old, new);
            a.added += add;
            a.removed += remove;
        }
    }
    Ok(a)
}

/// Copies files selected by the same ignore-aware walker as the file index: build artifacts,
/// dependency trees and `.git` never become part of a checkpoint, race or proof copy.
/// Dependency directories a copy links to instead of copying, so its checks find installed
/// packages. Only while the sandbox is on: a command in the copy can then read them but not write
/// through the link into the real workspace.
const SHARED_DEPENDENCIES: [&str; 3] = ["node_modules", ".venv", "venv"];

pub async fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    tokio::fs::create_dir_all(to).await?;
    if crate::sandbox::active() {
        for d in SHARED_DEPENDENCIES {
            let src = from.join(d);
            if src.is_dir() && !src.is_symlink() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&src, to.join(d))?;
            }
        }
    }
    for rel in crate::snapshot::walk(from, from)? {
        let src = from.join(&rel);
        let dst = to.join(&rel);
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if src.is_symlink() {
            let target = std::fs::read_link(&src)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dst)?;
            #[cfg(not(unix))]
            std::os::windows::fs::symlink_file(target, &dst)?;
        } else {
            tokio::fs::copy(&src, &dst).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn attempts_are_isolated_and_applied_exactly() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("keep.txt"), "same\n").unwrap();
        fs::write(root.path().join("edit.txt"), "old\n").unwrap();
        fs::write(root.path().join("gone.txt"), "bye\n").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        fs::create_dir(&ws).unwrap();
        copy_tree(root.path(), &ws).await.unwrap();
        let store = Store::open(&ws, &dir.path().join("data")).unwrap();
        let (_, before) = store.snapshot().unwrap();
        fs::write(ws.join("edit.txt"), "new\n").unwrap();
        fs::remove_file(ws.join("gone.txt")).unwrap();
        fs::create_dir_all(ws.join("sub")).unwrap();
        fs::write(ws.join("sub/added.txt"), "hi\n").unwrap();
        assert_eq!(fs::read_to_string(root.path().join("edit.txt")).unwrap(), "old\n", "the copy is private");
        let (_, after) = store.snapshot().unwrap();
        let mut a = Attempt {
            n: 1,
            changes: snapshot::changes(&before, &after),
            source: store,
            before,
            after,
            added: 0,
            removed: 0,
            checked: false,
            report: String::new(),
            error: None,
            _dir: dir,
        };
        let data = tempfile::tempdir().unwrap();
        let dest = Store::open(root.path(), data.path()).unwrap();
        a.error = Some("Incomplete".into());
        assert!(a.apply(&dest).is_err());
        a.error = None;
        fs::write(root.path().join("edit.txt"), "mine\n").unwrap();
        assert!(a.apply(&dest).unwrap_err().to_string().contains("edit.txt"));
        assert!(root.path().join("gone.txt").exists());
        fs::write(root.path().join("edit.txt"), "old\n").unwrap();
        fs::write(ws.join("edit.txt"), "not reviewed\n").unwrap();
        a.apply(&dest).unwrap();
        assert_eq!(fs::read_to_string(root.path().join("edit.txt")).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(root.path().join("sub/added.txt")).unwrap(), "hi\n");
        assert!(!root.path().join("gone.txt").exists());
        assert_eq!(fs::read_to_string(root.path().join("keep.txt")).unwrap(), "same\n");
    }

    #[tokio::test]
    async fn max_attempts_get_the_brief_and_a_team() {
        let dir = tempfile::tempdir().unwrap();
        let mut main = crate::agent::tests::agent(dir.path(), vec![vec![crate::message::Block::Text { text: "done".into() }]]);
        main.tools.add(crate::tools::computer::Computer::new());
        main.settings.check = Some("echo checked >> check.log".into());
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert_eq!(got[0].report, "done");
        assert!(got[0].checked);
        assert_eq!(got[0].versions("check.log").unwrap().1, b"checked\n");
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        let first = seen[0].messages[0].text();
        assert!(first.starts_with("[Eviq Max: attempt 1 of 1") && first.contains("\n\nfix the bug"), "{first}");
        assert!(seen[0].tools.iter().any(|t| t.name == "task"));
        assert!(seen[0].tools.iter().any(|t| t.name == "recall"));
        assert!(!seen[0].tools.iter().any(|t| matches!(t.name.as_str(), "computer" | "fetch")));
        assert!(!brief(2, 3, "x").contains("most direct sound approach."));
    }
}
