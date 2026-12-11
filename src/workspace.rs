//! Tools that show the model the task's real history and let it act on it, from Eviq's snapshots
//! rather than from memory:
//!
//! - `changes`: what changed during this task, or the diff of one file;
//! - `revert`: put files back exactly as they were at the start of the task or at one of its
//!   checkpoints, so a failed approach can be abandoned cleanly;
//! - `check`: run the project's verification command instead of guessing one.

use std::fmt::Write;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::agent::Agent;
use crate::message::ToolSpec;
use crate::snapshot::{self, Change, ChangeKind, Manifest};
use crate::tools::{Outcome, clip, line_delta, spec};

const DIFF_CHARS: usize = 20_000;

impl Agent {
    /// The verification command `check` runs: the configured check, else the project's tests.
    pub(crate) fn check_command(&self) -> Option<String> {
        self.settings.check.clone().or_else(|| crate::tools::test_command(self.root()))
    }

    pub(crate) fn workspace_specs(&self) -> Vec<ToolSpec> {
        let mut v = Vec::new();
        if self.store.is_some() {
            v.push(spec(
                "changes",
                "What changed in the workspace during this task, from Eviq's snapshots: every added, modified or \
                 deleted file with line counts, or the diff of one `path`. `since` takes a checkpoint number of this \
                 task instead of its start. It is the ground truth whatever made the change; review it before you \
                 report what you did.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "since": {"type": "integer", "minimum": 1}
                    }
                }),
            ));
            v.push(spec(
                "revert",
                "Undo changes made during this task, exactly: restore `paths` (every changed file when omitted) to \
                 how they were when the task began, or at checkpoint `to` of this task. Use it to abandon an approach \
                 that did not work before you try another. The user can undo a revert.",
                json!({
                    "type": "object",
                    "properties": {
                        "paths": {"type": "array", "items": {"type": "string"}},
                        "to": {"type": "integer", "minimum": 1}
                    }
                }),
            ));
        }
        if let Some(cmd) = self.check_command() {
            v.push(spec(
                "check",
                &format!(
                    "Run this project's verification command, `{cmd}`, optionally followed by `args` such as a test \
                     name or path. Use it instead of guessing how the project is tested."
                ),
                json!({"type": "object", "properties": {"args": {"type": "string"}}}),
            ));
        }
        v
    }

    /// The `check` call as the shell command it stands for.
    pub(crate) fn expand_check(&self, input: &Value) -> Option<Value> {
        let cmd = self.check_command()?;
        let args = input.get("args").and_then(Value::as_str).unwrap_or("").trim();
        let command = if args.is_empty() { cmd } else { format!("{cmd} {args}") };
        Some(json!({"command": command, "timeout": 900}))
    }

    /// The snapshot a task-relative checkpoint number refers to; `None` means the task's start.
    fn task_point(&self, n: Option<u64>) -> Result<(usize, snapshot::Digest)> {
        let start = self.session.checkpoints.iter().rev().find(|c| c.prompt).context("no task has started")?;
        match n {
            None => Ok((start.n, start.snap)),
            Some(n) => {
                let c = self.session.checkpoints.iter().find(|c| c.n as u64 == n).ok_or_else(|| anyhow!("no checkpoint {n}"))?;
                if c.n < start.n {
                    bail!("checkpoint {n} is from an earlier task; this task began at checkpoint {}", start.n);
                }
                Ok((c.n, c.snap))
            }
        }
    }

    /// Files changed since the task began (or since checkpoint `n` of it), and the two manifests.
    pub(crate) fn task_changes(&self, n: Option<u64>) -> Result<(usize, Manifest, Manifest, Vec<Change>)> {
        let store = self.store.as_ref().context("no workspace store")?;
        let (at, snap) = self.task_point(n)?;
        let before = store.manifest(snap)?;
        let (_, now) = store.snapshot()?;
        let changes = snapshot::changes(&before, &now);
        Ok((at, before, now, changes))
    }

    pub(crate) fn changes_tool(&self, input: &Value) -> Outcome {
        let run = || -> Result<Outcome> {
            let since = input.get("since").and_then(Value::as_u64);
            let (at, before, now, changes) = self.task_changes(since)?;
            let store = self.store.as_ref().unwrap();
            let text = |m: &Manifest, p: &str| -> Option<String> {
                m.get(p).and_then(|e| store.get(e.hash).ok()).and_then(|b| String::from_utf8(b).ok())
            };
            if let Some(path) = input.get("path").and_then(Value::as_str) {
                let rel = self.ctx.rel(&self.ctx.path(path));
                if !changes.iter().any(|c| c.path == rel) {
                    return Ok(Outcome::ok(format!("{rel} is unchanged since checkpoint {at}."), format!("changes {rel}: none")));
                }
                let (old, new) = (text(&before, &rel).unwrap_or_default(), text(&now, &rel).unwrap_or_default());
                let diff = similar::TextDiff::from_lines(&old, &new)
                    .unified_diff()
                    .context_radius(3)
                    .header(&format!("a/{rel}"), &format!("b/{rel}"))
                    .to_string();
                let (add, del) = line_delta(&old, &new);
                return Ok(Outcome::ok(clip(&diff, DIFF_CHARS), format!("changes {rel} (+{add} -{del})")));
            }
            if changes.is_empty() {
                return Ok(Outcome::ok(format!("Nothing changed since checkpoint {at}."), "changes: none"));
            }
            let mut out = format!(
                "Changed since checkpoint {at} (the {}):\n",
                if since.is_some() { "checkpoint you named" } else { "start of this task" }
            );
            for c in &changes {
                let mark = match c.kind {
                    ChangeKind::Added => 'A',
                    ChangeKind::Modified => 'M',
                    ChangeKind::Deleted => 'D',
                };
                let delta = match (text(&before, &c.path), text(&now, &c.path)) {
                    (old, new) if old.is_some() || new.is_some() => {
                        let (add, del) = line_delta(&old.unwrap_or_default(), &new.unwrap_or_default());
                        format!(" (+{add} -{del})")
                    }
                    _ => String::new(),
                };
                let _ = writeln!(out, "{mark} {}{delta}", c.path);
            }
            Ok(Outcome::ok(out, format!("changes: {} files", changes.len())))
        };
        run().unwrap_or_else(|e| Outcome::fail(format!("{e:#}")))
    }

    fn select_revert_paths(&self, input: &Value, changes: &[Change]) -> Result<Vec<String>> {
        let paths: Vec<String> = match input.get("paths").and_then(Value::as_array) {
            Some(ps) => ps
                .iter()
                .filter_map(Value::as_str)
                .map(|p| {
                    let path = self.ctx.path(p);
                    if !path.starts_with(self.root()) || path == self.root() {
                        bail!("{p} is outside the workspace");
                    }
                    Ok(self.ctx.rel(&path))
                })
                .collect::<Result<_>>()?,
            None => changes.iter().map(|c| c.path.clone()).collect(),
        };
        Ok(changes.iter().filter(|c| paths.contains(&c.path)).map(|c| c.path.clone()).collect())
    }

    pub(crate) fn revert_paths(&self, input: &Value) -> Result<Vec<String>> {
        let (_, _, _, changes) = self.task_changes(input.get("to").and_then(Value::as_u64))?;
        self.select_revert_paths(input, &changes)
    }

    pub(crate) fn revert_tool(&self, input: &Value, approved_paths: Option<&[String]>) -> Outcome {
        let run = || -> Result<Outcome> {
            let _write_lock = self.ctx.lock_live_workspace_write()?;
            anyhow::ensure!(self.root().canonicalize()? == self.root(), "The workspace root changed.");
            let to = input.get("to").and_then(Value::as_u64);
            let (at, before, now, changes) = self.task_changes(to)?;
            let store = self.store.as_ref().unwrap();
            let mut target = now.clone();
            let reverted = match approved_paths {
                Some(paths) => changes.iter().filter(|c| paths.contains(&c.path)).map(|c| c.path.clone()).collect(),
                None => self.select_revert_paths(input, &changes)?,
            };
            for rel in &reverted {
                match before.get(rel) {
                    Some(e) => target.insert(rel.clone(), *e),
                    None => target.remove(rel),
                };
            }
            if reverted.is_empty() {
                return Ok(Outcome::ok(format!("Nothing to revert: those files are unchanged since checkpoint {at}."), "revert: nothing"));
            }
            store.restore_from(&now, &target)?;
            let mut st = self.ctx.state.lock().unwrap();
            for rel in &reverted {
                st.seen.remove(&self.ctx.path(rel));
            }
            Ok(Outcome::ok(
                format!("Restored {} file(s) to checkpoint {at}: {}. Re-read them before editing.", reverted.len(), reverted.join(", ")),
                format!("revert {} files to checkpoint {at}", reverted.len()),
            ))
        };
        run().unwrap_or_else(|e| Outcome::fail(format!("{e:#}")))
    }
}
