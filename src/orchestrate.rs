//! Runs durable workspace tasks in separate resumable sessions.
//!
//! The runner is deliberately ordinary: one local JSON queue, one child `eviq --print` process at
//! a time, no daemon. Running one task at a time keeps independent sessions from writing over each
//! other in the same workspace; isolated parallel workspaces can build on this later.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::policy::Mode;
use crate::session::Session;
use crate::tasks::{Status, Tasks};

/// How a worker session is invoked. The child is another copy of this binary, so provider,
/// sandbox, hooks, skills and permission configuration behave exactly as they do for the user.
pub(crate) struct Worker {
    pub program: PathBuf,
    pub mode: Option<Mode>,
    pub model: Option<String>,
    pub check: Option<String>,
    pub script: Option<PathBuf>,
    pub no_sandbox: bool,
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Plan => "plan",
        Mode::Ask => "ask",
        Mode::Guarded => "guarded",
        Mode::Auto => "auto",
        Mode::Full => "full",
    }
}

impl Worker {
    fn command(&self, root: &Path, session: &str, prompt: &str) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.arg("--print").arg("--resume").arg(session).arg("--dir").arg(root);
        if let Some(mode) = self.mode {
            cmd.arg("--mode").arg(mode_name(mode));
        }
        if let Some(model) = &self.model {
            cmd.arg("--model").arg(model);
        }
        if let Some(check) = &self.check {
            cmd.arg("--check").arg(check);
        }
        if let Some(script) = &self.script {
            cmd.arg("--script").arg(script);
        }
        if self.no_sandbox {
            cmd.arg("--no-sandbox");
        }
        cmd.arg("--").arg(prompt);
        cmd
    }
}

struct Claim {
    id: usize,
    title: String,
    session: String,
}

/// Claims one ready task and gives it a durable session while the queue lock is still held.
fn claim(data: &Path, sessions: &Path, root: &Path, skip: &[usize]) -> Result<Option<Claim>> {
    let mut tasks = Tasks::open(data)?;
    let Some(id) = tasks.next_ready_excluding(skip) else { return Ok(None) };
    let task = tasks.list.iter().find(|t| t.id == id).expect("ready task exists");
    let title = task.title.clone();
    let session = match &task.session {
        Some(s) => s.clone(),
        None => Session::create(sessions, root)?.id,
    };
    tasks.claim(id, &session)?;
    Ok(Some(Claim { id, title, session }))
}

/// Requeue active tasks whose worker session is known to have stopped without closing cleanly.
/// Live workers keep their task active, so a second runner cannot double-run it.
fn recover_interrupted(data: &Path, sessions: &Path) -> Result<usize> {
    let interrupted: Vec<String> =
        crate::session::interrupted(sessions).into_iter().filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).collect();
    if interrupted.is_empty() {
        return Ok(0);
    }
    let mut tasks = Tasks::open(data)?;
    let ids: Vec<usize> = tasks
        .list
        .iter()
        .filter(|t| t.status == Status::Active && t.session.as_ref().is_some_and(|s| interrupted.contains(s)))
        .map(|t| t.id)
        .collect();
    for id in &ids {
        tasks.finish_active(*id, Status::Queued, "worker interrupted; rerunning resumes the attached session")?;
    }
    Ok(ids.len())
}

/// Runs ready tasks in dependency order, one durable session at a time. A worker that exits
/// successfully finishes its task; a failed worker leaves its session attached and requeues the
/// task with the exit status in its note. Returns `(started, failed)`.
pub(crate) fn run_ready(root: &Path, data: &Path, sessions: &Path, worker: &Worker, limit: Option<usize>) -> Result<(usize, usize)> {
    let recovered = recover_interrupted(data, sessions)?;
    if recovered > 0 {
        eprintln!("recovered {recovered} interrupted task(s)");
    }
    let mut ran = 0;
    let mut failed = 0;
    let mut attempted = Vec::new();
    while limit.is_none_or(|n| ran < n) {
        let Some(work) = claim(data, sessions, root, &attempted)? else { break };
        attempted.push(work.id);
        println!("task {} started in session {}", work.id, work.session);
        let prompt = format!("Task #{}: {}", work.id, work.title);
        let status = worker
            .command(root, &work.session, &prompt)
            .status()
            .with_context(|| format!("starting worker {}", worker.program.display()))?;
        let mut tasks = Tasks::open(data)?;
        if status.success() {
            tasks.finish_active(work.id, Status::Done, "")?;
            println!("task {} done", work.id);
        } else {
            let note = match status.code() {
                Some(code) => format!("worker exited with status {code}"),
                None => "worker ended without an exit status".into(),
            };
            tasks.finish_active(work.id, Status::Queued, &note)?;
            failed += 1;
            eprintln!("task {} requeued: {note}", work.id);
        }
        ran += 1;
    }
    Ok((ran, failed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fake_worker(dir: &Path, log: &Path, code: i32) -> Worker {
        let script = dir.join("fake-eviq");
        std::fs::write(&script, format!("#!/bin/sh\nfor last do :; done\nprintf '%s\\n' \"$last\" >> '{}'\nexit {code}\n", log.display()))
            .unwrap();
        let mut mode = std::fs::metadata(&script).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(&script, mode).unwrap();
        Worker { program: script, mode: None, model: None, check: None, script: None, no_sandbox: false }
    }

    #[test]
    fn ready_tasks_run_in_separate_durable_sessions() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let mut tasks = Tasks::open(data.path()).unwrap();
        let first = tasks.add("first task", vec![]).unwrap();
        let second = tasks.add("second task", vec![first]).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 0);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (2, 0));
        let prompts = std::fs::read_to_string(log).unwrap();
        assert!(prompts.contains("Task #1: first task"), "{prompts}");
        assert!(prompts.contains("Task #2: second task"), "{prompts}");
        let tasks = Tasks::open(data.path()).unwrap();
        assert!(tasks.list.iter().all(|t| t.status == Status::Done));
        let a = tasks.list.iter().find(|t| t.id == first).unwrap();
        let b = tasks.list.iter().find(|t| t.id == second).unwrap();
        assert_ne!(a.session, b.session);
        for task in [a, b] {
            let id = task.session.as_ref().unwrap();
            assert!(sessions.join(format!("{id}.jsonl")).exists());
        }
    }

    #[test]
    fn interrupted_workers_are_requeued_and_resumed() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let session = Session::create(&sessions, root.path()).unwrap();
        let session_path = session.path().unwrap();
        let id = session.id.clone();
        std::fs::write(session_path.with_extension("live"), r#"{"pid":999999,"since":1,"boot":"another boot","started":1}"#).unwrap();
        let mut tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.add("interrupted task", vec![]).unwrap();
        tasks.claim(task, &id).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 0);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 0));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == task).unwrap();
        assert_eq!(task.status, Status::Done);
        assert_eq!(task.session.as_deref(), Some(id.as_str()));
    }

    #[test]
    fn failed_workers_requeue_without_erasing_their_session() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let mut tasks = Tasks::open(data.path()).unwrap();
        let id = tasks.add("failing task", vec![]).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 7);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 1));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == id).unwrap();
        assert_eq!(task.status, Status::Queued);
        assert!(task.session.is_some());
        assert!(task.note.contains("status 7"), "{}", task.note);
    }
}
