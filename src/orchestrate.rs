//! Runs durable workspace tasks in separate resumable sessions.
//!
//! The runner is deliberately ordinary: one local JSON queue, one child `eviq --print` process at
//! a time, no daemon. Running one task at a time keeps independent sessions from writing over each
//! other in the same workspace; isolated parallel workspaces can build on this later.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

use crate::policy::Mode;
use crate::session::Session;
use crate::tasks::{FileLock, Status, Tasks};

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
    fn command(&self, root: &Path, session: &str) -> Command {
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

/// Requeue runner-owned active tasks whose worker session stopped without closing cleanly, and
/// active attached tasks with no live worker marker at all. The latter happens when Ctrl-C lets a
/// child cancel cleanly while the runner dies before it can update the queue. Tasks merely marked
/// active by hand are not runner-owned and are left alone.
fn recover_interrupted(data: &Path, sessions: &Path) -> Result<usize> {
    let interrupted: Vec<String> =
        crate::session::interrupted(sessions).into_iter().filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).collect();
    let mut tasks = Tasks::open(data)?;
    let ids: Vec<usize> = tasks
        .list
        .iter()
        .filter(|t| {
            if t.status != Status::Active || !t.runner {
                return false;
            }
            // A detached runner-owned task may still have a live worker whose identity is no
            // longer recorded. Never start a duplicate automatically; detaching transfers
            // responsibility back to the user, who can explicitly queue the task again.
            let Some(session) = &t.session else { return false };
            interrupted.contains(session) || !sessions.join(format!("{session}.live")).exists()
        })
        .map(|t| t.id)
        .collect();
    for id in &ids {
        tasks.finish_active(*id, Status::Queued, "worker interrupted; rerunning continues the task")?;
    }
    Ok(ids.len())
}

fn runner_lock(data: &Path) -> Result<FileLock> {
    FileLock::try_acquire(&data.join("runner.lock"), "running queued tasks")
}

/// Runs ready tasks in dependency order, one durable session at a time. Workers must mark their
/// task done explicitly; merely reaching the end of a conversation is not evidence that free-form
/// work finished. Failed or unmarked workers leave their session attached and are requeued with
/// the reason in the task note. Returns `(started, failed)`.
pub(crate) fn run_ready(root: &Path, data: &Path, sessions: &Path, worker: &Worker, limit: Option<usize>) -> Result<(usize, usize)> {
    // The queue lock is held only for individual updates. This separate runner lock is held for
    // the whole run, so two `task run` processes cannot start independent workers that write to
    // the same workspace concurrently.
    let _runner = runner_lock(data)?;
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
        let prompt = format!(
            "Task #{}: {}\n\nThis is persistent workspace task #{}. When the task is fully complete, use the `tasks` tool to mark task {} done before your final answer. If it is not complete, leave it active and explain why.",
            work.id, work.title, work.id, work.id
        );
        // The prompt travels on stdin rather than argv: task titles can be private, while process
        // command lines are visible to other local users on many systems.
        let mut cmd = worker.command(root, &work.session);
        cmd.stdin(Stdio::piped());
        let mut child = cmd.spawn().with_context(|| format!("starting worker {}", worker.program.display()))?;
        let input_result = child.stdin.take().map(|mut input| {
            let result = input.write_all(prompt.as_bytes());
            drop(input);
            result
        });
        let status = child.wait().with_context(|| format!("waiting for worker {}", worker.program.display()))?;
        if let Some(result) = input_result {
            result.context("sending the task to the worker")?;
        }
        let mut tasks = Tasks::open(data)?;
        let marked_done = tasks.list.iter().any(|t| t.id == work.id && t.status == Status::Done);
        if status.success() && marked_done {
            println!("task {} done", work.id);
        } else {
            let note = if status.success() {
                "worker exited without marking the task done".into()
            } else {
                match status.code() {
                    Some(code) => format!("worker exited with status {code}"),
                    None => "worker ended without an exit status".into(),
                }
            };
            let mut requeued = tasks.finish_active(work.id, Status::Queued, &note)?;
            if !requeued && !status.success() {
                // A worker can report completion and then fail while finishing its answer. The
                // nonzero exit means that agent-recorded completion cannot be trusted, but a
                // direct user completion still wins over the worker failure.
                requeued = tasks.requeue_worker_done(work.id, &work.session, &note)?;
            }
            let manually_done = tasks.list.iter().any(|t| t.id == work.id && t.status == Status::Done && !t.completed_by_agent);
            if requeued {
                failed += 1;
                eprintln!("task {} requeued: {note}", work.id);
            } else if manually_done && !status.success() {
                println!("task {} was marked done directly; worker failure is not retried", work.id);
            } else {
                failed += 1;
                eprintln!("task {} worker ended without a queue update: {note}", work.id);
            }
        }
        ran += 1;
    }
    Ok((ran, failed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fake_worker(dir: &Path, log: &Path, code: i32, mark_done: bool) -> Worker {
        let script = dir.join("fake-eviq");
        let mark = if mark_done {
            format!(
                "python3 - \"$input\" '{}' <<'PY'\nimport json, re, sys\nprompt = open(sys.argv[1]).read()\nmatch = re.search(r'Task #(\\d+):', prompt)\nif match:\n    path = sys.argv[2] + '/tasks.json'\n    tasks = json.load(open(path))\n    for task in tasks:\n        if task['id'] == int(match.group(1)) and task['status'] == 'active':\n            task['status'] = 'done'
            task['completed_by_agent'] = True\n    done = {{task['id'] for task in tasks if task['status'] == 'done'}}\n    for task in tasks:\n        if task['status'] == 'blocked' and all(dep in done for dep in task.get('blocked_by', [])):\n            task['status'] = 'queued'\n    open(path, 'w').write(json.dumps(tasks))\nPY\n",
                dir.display()
            )
        } else {
            String::new()
        };
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ninput='{}'/worker-input\ncat > \"$input\"\ncat \"$input\" >> '{}'\n{mark}exit {code}\n",
                dir.display(),
                log.display()
            ),
        )
        .unwrap();
        let mut mode = std::fs::metadata(&script).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(&script, mode).unwrap();
        Worker { program: script, mode: None, model: None, check: None, script: None, no_sandbox: false }
    }

    fn manual_done_worker(dir: &Path, log: &Path, code: i32) -> Worker {
        let worker = fake_worker(dir, log, code, true);
        let text = std::fs::read_to_string(&worker.program).unwrap();
        std::fs::write(&worker.program, text.replace("            task['completed_by_agent'] = True\n", "")).unwrap();
        worker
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

        let worker = fake_worker(data.path(), &log, 0, true);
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

        let worker = fake_worker(data.path(), &log, 0, true);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 0));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == task).unwrap();
        assert_eq!(task.status, Status::Done);
        assert_eq!(task.session.as_deref(), Some(id.as_str()));
    }

    #[test]
    fn successful_output_without_a_done_update_does_not_finish_the_task() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let mut tasks = Tasks::open(data.path()).unwrap();
        let id = tasks.add("produce a report", vec![]).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 0, false);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 1));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == id).unwrap();
        assert_eq!(task.status, Status::Queued);
        assert!(task.note.contains("without marking"), "{}", task.note);
    }

    #[test]
    fn active_tasks_with_no_live_worker_are_recovered() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let session = Session::create(&sessions, root.path()).unwrap();
        let id = session.id.clone();
        drop(session);
        let mut tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.add("stranded task", vec![]).unwrap();
        tasks.claim(task, &id).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 0, true);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 0));
        let tasks = Tasks::open(data.path()).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == task).unwrap().status, Status::Done);
    }

    #[test]
    fn failed_workers_requeue_even_if_they_marked_done_first() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let mut tasks = Tasks::open(data.path()).unwrap();
        let first = tasks.add("prerequisite", vec![]).unwrap();
        let dependent = tasks.add("dependent", vec![first]).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 7, true);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 1));
        let tasks = Tasks::open(data.path()).unwrap();
        let first = tasks.list.iter().find(|t| t.id == first).unwrap();
        let dependent = tasks.list.iter().find(|t| t.id == dependent).unwrap();
        assert_eq!(first.status, Status::Queued);
        assert!(first.note.contains("status 7"), "{}", first.note);
        assert_eq!(dependent.status, Status::Blocked);
    }

    #[test]
    fn detached_runner_owned_tasks_are_not_duplicated() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let session = Session::create(&sessions, root.path()).unwrap();
        let id = session.id.clone();
        drop(session);
        let mut tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.add("detached task", vec![]).unwrap();
        tasks.claim(task, &id).unwrap();
        tasks.attach(task, None, None).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 0, true);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (0, 0));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == task).unwrap();
        assert_eq!(task.status, Status::Active);
        assert_eq!(task.session, None);
    }

    #[test]
    fn externally_completed_failure_is_not_requeued() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let mut tasks = Tasks::open(data.path()).unwrap();
        let id = tasks.add("manual completion", vec![]).unwrap();
        drop(tasks);

        let worker = manual_done_worker(data.path(), &log, 7);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 0));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == id).unwrap();
        assert_eq!(task.status, Status::Done);
    }

    #[test]
    fn manually_active_tasks_without_worker_sessions_are_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let sessions = data.path().join("sessions");
        let log = data.path().join("worker.log");
        let mut tasks = Tasks::open(data.path()).unwrap();
        let id = tasks.add("manual work", vec![]).unwrap();
        tasks.attach(id, Some("manual-session".into()), None).unwrap();
        tasks.set_status(id, Status::Active).unwrap();
        drop(tasks);

        let worker = fake_worker(data.path(), &log, 0, true);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (0, 0));
        let tasks = Tasks::open(data.path()).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == id).unwrap().status, Status::Active);
    }

    #[test]
    fn worker_arguments_do_not_expose_task_text() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker { program: dir.path().join("eviq"), mode: None, model: None, check: None, script: None, no_sandbox: false };
        let cmd = worker.command(dir.path(), "session-id");
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(!args.iter().any(|a| a.contains("private task")), "{args:?}");
    }

    #[test]
    fn one_runner_lock_excludes_another_runner() {
        let data = tempfile::tempdir().unwrap();
        let _lock = runner_lock(data.path()).unwrap();
        let err = runner_lock(data.path()).unwrap_err().to_string();
        assert!(err.contains("running queued tasks"), "{err}");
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

        let worker = fake_worker(data.path(), &log, 7, false);
        let ran = run_ready(root.path(), data.path(), &sessions, &worker, None).unwrap();
        assert_eq!(ran, (1, 1));
        let tasks = Tasks::open(data.path()).unwrap();
        let task = tasks.list.iter().find(|t| t.id == id).unwrap();
        assert_eq!(task.status, Status::Queued);
        assert!(task.session.is_some());
        assert!(task.note.contains("status 7"), "{}", task.note);
    }
}
