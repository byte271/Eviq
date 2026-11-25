//! `/race N <prompt>`: N independent attempts at one prompt, each in a private copy of the
//! workspace, run concurrently and ranked by the project check. The user adopts one; its changes
//! land in the real workspace as a single rewindable step. No other agent can do this safely,
//! because none can checkpoint and diff a whole tree.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::agent::{Agent, Approval, Event, Host};
use crate::cancel::Cancel;
use crate::policy::{Mode, Policy};
use crate::session::Session;
use crate::store::{self, Change, ChangeKind, Store};

pub struct Attempt {
    pub n: usize,
    pub ws: PathBuf,
    pub changes: Vec<Change>,
    pub added: usize,
    pub removed: usize,
    /// `None` when no check command is configured.
    pub check: Option<bool>,
    pub report: String,
    pub error: Option<String>,
    _dir: tempfile::TempDir,
}

impl Attempt {
    /// Sort key: passing check first, then no error, then any change at all, then the smallest diff.
    fn rank(&self) -> (bool, bool, bool, usize) {
        (self.check == Some(false), self.error.is_some(), self.changes.is_empty(), self.added + self.removed)
    }
}

struct Quiet;

impl Host for Quiet {
    fn event(&mut self, _: Event) {}
    fn approve(&mut self, tool: &str, _: &str, input: &Value) -> Approval {
        match input.get("command").and_then(Value::as_str) {
            _ if tool == "computer" => Approval::Deny("race attempts cannot control the computer".into()),
            Some(cmd) if crate::policy::installs(cmd) => Approval::Deny("race attempts cannot install software".into()),
            _ => Approval::Once,
        }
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
    let mut agent = Agent::new(main.provider.clone(), store, Session::ephemeral(), Policy::new(Mode::Auto, []), settings);
    agent.tools = main.tools.clone();
    agent.roles = main.roles.clone();
    let mine = agent.arm();
    let (parent, child) = (cancel.clone(), mine.clone());
    let relay = tokio::spawn(async move {
        parent.fired().await;
        child.fire();
    });
    let result = agent.prompt(prompt, &mut Quiet).await;
    relay.abort();
    let report = agent.session.messages.last().map(|m| m.text()).unwrap_or_default().trim().to_string();
    let (_, after) = agent.store.as_ref().unwrap().snapshot()?;
    let changes = store::changes(&before, &after);
    let (mut added, mut removed) = (0, 0);
    for c in &changes {
        let old = fs::read_to_string(main.root().join(&c.path)).unwrap_or_default();
        let new = fs::read_to_string(ws.join(&c.path)).unwrap_or_default();
        let (a, r) = crate::tools::line_delta(&old, &new);
        added += a;
        removed += r;
    }
    let check = match &main.settings.check {
        Some(cmd) if result.is_ok() => Some(passes(cmd, &ws).await),
        _ => None,
    };
    Ok(Attempt { n, ws, changes, added, removed, check, report, error: result.err().map(|e| format!("{e:#}")), _dir: dir })
}

pub async fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let mut cp = tokio::process::Command::new("cp");
    cp.arg("-a");
    if cfg!(target_os = "linux") {
        cp.arg("--reflink=auto");
    } else if cfg!(target_os = "macos") {
        cp.arg("-c");
    }
    let status = cp.arg(format!("{}/.", from.display())).arg(to).status().await.context("running cp")?;
    if !status.success() {
        bail!("could not copy the workspace for racing");
    }
    Ok(())
}

async fn passes(cmd: &str, dir: &Path) -> bool {
    let mut c = tokio::process::Command::new("bash");
    c.arg("-c").arg(cmd).current_dir(dir).env("EVIQ", "1").kill_on_drop(true);
    c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    matches!(tokio::time::timeout(Duration::from_secs(600), c.status()).await, Ok(Ok(s)) if s.success())
}

/// Copies an attempt's changes into `root`.
pub fn apply(a: &Attempt, root: &Path) -> Result<()> {
    apply_changes(&a.ws, &a.changes, root)
}

/// Copies `changes` (paths relative to `ws`) into `root`.
pub fn apply_changes(ws: &Path, changes: &[Change], root: &Path) -> Result<()> {
    for c in changes {
        if c.path.is_empty() || !Path::new(&c.path).components().all(|p| matches!(p, Component::Normal(n) if n != ".git")) {
            bail!("refusing unsafe path {:?}", c.path);
        }
        let (src, dst) = (ws.join(&c.path), root.join(&c.path));
        store::reject_link_parents(root, &dst)?;
        if c.kind == ChangeKind::Deleted {
            match fs::remove_file(&dst) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => continue,
            }
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::symlink_metadata(&dst).is_ok_and(|m| m.file_type().is_symlink()) {
            fs::remove_file(&dst)?;
        }
        store::reject_link_parents(ws, &src)?;
        let meta = fs::symlink_metadata(&src)?;
        if meta.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&src)?, &dst)?;
        } else {
            if !meta.is_file() || meta.len() > store::MAX_FILE {
                bail!("cannot merge {}: not a snapshot-sized regular file", c.path);
            }
            store::atomic_write(&dst, &fs::read(src)?, Some(meta.permissions().mode())).with_context(|| format!("copying {}", c.path))?;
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
        let a = Attempt {
            n: 1,
            changes: store::changes(&before, &after),
            ws,
            added: 0,
            removed: 0,
            check: None,
            report: String::new(),
            error: None,
            _dir: dir,
        };
        apply(&a, root.path()).unwrap();
        assert_eq!(fs::read_to_string(root.path().join("edit.txt")).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(root.path().join("sub/added.txt")).unwrap(), "hi\n");
        assert!(!root.path().join("gone.txt").exists());
        assert_eq!(fs::read_to_string(root.path().join("keep.txt")).unwrap(), "same\n");
        assert!(passes("test -f sub/added.txt", &a.ws).await && !passes("false", &a.ws).await);
    }

    #[tokio::test]
    async fn max_attempts_get_the_brief_and_a_team() {
        let dir = tempfile::tempdir().unwrap();
        let main = crate::agent::tests::agent(dir.path(), vec![vec![crate::model::Block::Text { text: "done".into() }]]);
        let got = run(&main, 1, "fix the bug", true, &Cancel::default(), &|_| {}).await.unwrap();
        assert_eq!(got[0].report, "done");
        let seen = crate::agent::tests::script(&main).seen.lock().unwrap();
        let first = seen[0].messages[0].text();
        assert!(first.starts_with("[Eviq Max: attempt 1 of 1") && first.ends_with("fix the bug"), "{first}");
        assert!(seen[0].tools.iter().any(|t| t.name == "task"));
        assert!(!brief(2, 3, "x").contains("most direct sound approach."));
    }
}
