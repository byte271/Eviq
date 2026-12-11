//! A small persistent task manager for work that spans prompts and sessions.
//!
//! This is intentionally local and boring: one JSON file per workspace, no daemon, no network.
//! Agent-visible checklists remain the `plan` tool; these tasks are the user's durable queue.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub(crate) const DEPENDENCY_EVIDENCE_OPEN: &str = "<eviq-dependency-evidence>";
pub(crate) const DEPENDENCY_EVIDENCE_CLOSE: &str = "</eviq-dependency-evidence>";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Active,
    Blocked,
    Done,
    Cancelled,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Active => "active",
            Status::Blocked => "blocked",
            Status::Done => "done",
            Status::Cancelled => "cancelled",
        }
    }
}

/// Deterministic acceptance evidence approved with a planned task. Exact file checks are
/// compared byte-for-byte; `shell` is an optional sandboxed read-only command run in validation copies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Checks {
    #[serde(default)]
    pub files: Vec<FileCheck>,
    #[serde(default)]
    pub shell: String,
}

impl Checks {
    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty() && self.shell.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileCheck {
    pub path: String,
    pub exact: String,
}

/// Normalizes a planner/workspace control path into the same lexical slash-separated shape used
/// by snapshots. Parent traversal, absolute paths and empty aliases are rejected because scope
/// enforcement must mean the same thing in every copied workspace.
pub(crate) fn normalize_workspace_path(raw: &str, field: &str) -> Result<String> {
    if raw.chars().any(char::is_control) {
        bail!("{field} contains control characters");
    }
    let raw = raw.trim();
    if raw.is_empty() {
        bail!("{field} is empty");
    }
    if raw == "." {
        return Ok(".".into());
    }
    if raw.contains('\\') {
        bail!("{field} must use forward slashes");
    }
    let mut parts = Vec::new();
    for component in Path::new(raw).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(part) => parts.push(part.to_str().with_context(|| format!("{field} is not UTF-8"))?),
            std::path::Component::ParentDir => bail!("{field} cannot contain `..`"),
            std::path::Component::RootDir | std::path::Component::Prefix(_) => bail!("{field} must be workspace-relative"),
        }
    }
    if parts.is_empty() {
        bail!("{field} is empty");
    }
    Ok(parts.join("/"))
}

/// Normalizes one planner-approved write scope. File scopes are exact paths; directory scopes
/// must end in `/` and cover only descendants. Keeping that distinction explicit prevents a
/// weak planner from accidentally owning a whole directory when it meant one output file.
pub(crate) fn normalize_write_scope(raw: &str, field: &str) -> Result<String> {
    let directory = raw.trim_end().ends_with('/');
    let base = raw.trim_end().trim_end_matches('/');
    let path = normalize_workspace_path(base, field)?;
    if directory && path != "." { Ok(format!("{path}/")) } else { Ok(path) }
}

/// Exact file write-scope matching. `src/` includes `src/lib.rs` but not `src` itself or
/// `src2/file`; `src/lib.rs` includes only that file. `.` is an explicit whole-workspace scope.
pub(crate) fn path_in_write_scope(path: &str, scopes: &[String]) -> bool {
    scopes.iter().any(|scope| scope == "." || if scope.ends_with('/') { path.starts_with(scope) } else { path == scope })
}

/// Directory write-scope matching for empty-directory creation or removal. Only `.` and scopes
/// written with a trailing slash can own directories.
pub(crate) fn dir_in_write_scope(path: &str, scopes: &[String]) -> bool {
    let as_descendant = format!("{path}/");
    scopes.iter().any(|scope| {
        scope == "."
            || (scope.ends_with('/') && as_descendant.starts_with(scope.as_str()))
            // Exact file ownership necessarily includes creating its parent directories, but
            // not turning the owned file path itself into a directory.
            || (!scope.ends_with('/') && scope.starts_with(&as_descendant))
    })
}

/// Directory replacement deletes whatever file or link previously occupied `path`. It is allowed
/// only when that same path is owned: `.`, an exact file entry, or a descendant of a trailing-slash
/// directory entry. Owning children below `path` does not own the incompatible ancestor itself.
pub(crate) fn dir_replacement_in_write_scope(path: &str, scopes: &[String]) -> bool {
    scopes
        .iter()
        .any(|scope| scope == "." || (!scope.ends_with('/') && scope == path) || (scope.ends_with('/') && path.starts_with(scope.as_str())))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: usize,
    pub title: String,
    /// Complete worker instruction when a planner produced one; empty means `title` is the whole brief.
    #[serde(default)]
    pub brief: String,
    /// Planner-approved write ownership. `None` is a legacy/manual unrestricted row; `Some([])`
    /// means the task is intentionally read-only. File entries are exact; directory entries end in `/` and cover descendants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writes: Option<Vec<String>>,
    /// Planner-approved deterministic acceptance checks run by the runner around the merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<Checks>,
    pub status: Status,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub checkpoint: Option<usize>,
    #[serde(default)]
    pub blocked_by: Vec<usize>,
    #[serde(default)]
    pub note: String,
    /// Whether the active state belongs to a `task run` worker rather than a manual status label.
    #[serde(default)]
    pub runner: bool,
    /// Whether the current done state was recorded by an agent rather than a direct user command.
    #[serde(default)]
    pub completed_by_agent: bool,
    /// A persistent runner merged this task's workspace changes and then marked it done.
    #[serde(default)]
    pub runner_done: bool,
    /// When the runner's workspace merge became part of the live workspace. It stays set while
    /// post-merge validation runs and after successful completion, giving undo exact provenance.
    #[serde(default)]
    pub runner_merged_ns: u64,
    pub created: u64,
    pub updated: u64,
    /// Nanosecond ordering used to compare completion with undo checkpoints.
    #[serde(default)]
    pub updated_ns: u64,
}

/// Where the persistent queue lives. Parallel worker sessions receive EVIQ_TASKS_DIR so their
/// built-in task tool cannot close central work before the runner has merged their private copy.
pub(crate) fn queue_dir(project: &std::path::Path) -> std::path::PathBuf {
    std::env::var_os("EVIQ_TASKS_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| project.to_path_buf())
}

fn queue_dir_choice(
    project: &std::path::Path,
    root: &std::path::Path,
    redirected: Option<std::path::PathBuf>,
    parallel_root: Option<std::path::PathBuf>,
) -> std::path::PathBuf {
    match (redirected, parallel_root) {
        // The redirect belongs to the outer isolated worker root. Nested race/team copies inherit
        // the environment but are separate speculative workspaces, so they get their own queue
        // rather than sharing mutable state with sibling attempts.
        (Some(redirected), Some(parallel_root)) if parallel_root == root => redirected,
        (Some(redirected), None) => redirected,
        _ => project.to_path_buf(),
    }
}

pub(crate) fn queue_dir_in_root(project: &std::path::Path, root: &std::path::Path) -> std::path::PathBuf {
    queue_dir_choice(
        project,
        root,
        std::env::var_os("EVIQ_TASKS_DIR").map(std::path::PathBuf::from),
        std::env::var_os("EVIQ_PARALLEL_ROOT").map(std::path::PathBuf::from),
    )
}

/// Records completion proof for the one parallel task owning this process. Returns false when
/// the caller named another task, so a wrong model action cannot become proof.
pub(crate) fn record_parallel_completion_for(root: &std::path::Path, id: Option<usize>, expected: usize) -> Result<bool> {
    if id != Some(expected) {
        return Ok(false);
    }
    crate::snapshot::durable_write(&root.join(crate::snapshot::COMPLETION_MARKER), b"done\n", None)?;
    Ok(true)
}

pub(crate) fn record_parallel_completion(root: &std::path::Path, id: Option<usize>) -> Result<bool> {
    let expected = std::env::var("EVIQ_PARALLEL_TASK")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .context("parallel task identity is unavailable")?;
    record_parallel_completion_for(root, id, expected)
}

fn touch(task: &mut Task) {
    task.updated = crate::session::now();
    task.updated_ns = crate::session::now_ns();
}

/// Completion state captured when undo requeues a task, so redo can restore it only if the
/// requeued row is still untouched.
pub(crate) struct RequeuedCompletion {
    pub before: Task,
    pub after: Task,
}

pub struct Tasks {
    path: PathBuf,
    pub list: Vec<Task>,
    _lock: FileLock,
}

pub(crate) const WORKSPACE_WRITE_LOCK: &str = "workspace-write.lock";

/// Serializes live-workspace mutation with isolated-task merges. The lock file is central runner
/// state, never workspace content.
pub(crate) fn lock_workspace_write(data: &Path) -> Result<FileLock> {
    FileLock::acquire(&data.join(WORKSPACE_WRITE_LOCK), "changing the workspace")
}

#[derive(Debug)]
pub(crate) struct FileLock {
    _file: std::fs::File,
}

#[cfg(all(test, windows))]
#[test]
fn windows_lock_excludes_a_second_handle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("write.lock");
    let first = FileLock::try_acquire(&path, "testing a Windows lock").unwrap();
    assert!(FileLock::try_acquire(&path, "testing a Windows lock").is_err());
    drop(first);
    assert!(FileLock::try_acquire(&path, "testing a Windows lock").is_ok());
}

#[cfg(windows)]
impl Drop for FileLock {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
        let mut offset = windows_sys::Win32::System::IO::OVERLAPPED::default();
        unsafe { UnlockFileEx(self._file.as_raw_handle(), 0, 1, 0, &mut offset) };
    }
}

#[cfg(unix)]
impl Drop for FileLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;

        // A concurrent fork can still hold this open file description until exec.
        // SAFETY: the guard owns a valid descriptor and unlocking does not close it.
        unsafe { libc::flock(self._file.as_raw_fd(), libc::LOCK_UN) };
    }
}

impl FileLock {
    pub(crate) fn acquire(path: &Path, activity: &str) -> Result<Self> {
        Self::acquire_with_timeout(path, activity, std::time::Duration::from_secs(5))
    }

    pub(crate) fn try_acquire(path: &Path, activity: &str) -> Result<Self> {
        Self::acquire_with_timeout(path, activity, std::time::Duration::ZERO)
    }

    fn acquire_with_timeout(path: &Path, activity: &str, timeout: std::time::Duration) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("locking {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let start = std::time::Instant::now();
            loop {
                // SAFETY: file owns a valid descriptor throughout acquisition.
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    break;
                }
                if start.elapsed() > timeout {
                    bail!("another Eviq process is {activity}");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
            use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx};
            let start = std::time::Instant::now();
            loop {
                let mut offset = windows_sys::Win32::System::IO::OVERLAPPED::default();
                let locked =
                    unsafe { LockFileEx(file.as_raw_handle(), LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &mut offset) };
                if locked != 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_LOCK_VIOLATION as i32) {
                    return Err(err.into());
                }
                if start.elapsed() >= timeout {
                    bail!("another Eviq process is {activity}");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        Ok(Self { _file: file })
    }
}

impl Tasks {
    pub fn open(project: &Path) -> Result<Self> {
        let _lock = FileLock::acquire(&project.join("tasks.lock"), "updating the task queue")?;
        let path = project.join("tasks.json");
        let list = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { path, list, _lock })
    }

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::snapshot::atomic_write(&self.path, serde_json::to_string_pretty(&self.list)?.as_bytes(), None)
    }

    pub fn add(&mut self, title: &str, blocked_by: Vec<usize>) -> Result<usize> {
        self.add_with_brief(title, "", blocked_by)
    }

    pub fn add_with_brief(&mut self, title: &str, brief: &str, blocked_by: Vec<usize>) -> Result<usize> {
        let title = title.trim();
        if title.is_empty() {
            bail!("task title is empty");
        }
        for id in &blocked_by {
            if !self.list.iter().any(|t| t.id == *id) {
                bail!("no task {id}");
            }
        }
        let now = crate::session::now();
        let id = self.list.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        let status = if blocked_by.iter().any(|id| self.list.iter().any(|t| t.id == *id && t.status != Status::Done)) {
            Status::Blocked
        } else {
            Status::Queued
        };
        self.list.push(Task {
            id,
            title: title.into(),
            brief: brief.trim().into(),
            writes: None,
            checks: None,
            status,
            session: None,
            checkpoint: None,
            blocked_by,
            note: String::new(),
            runner: false,
            completed_by_agent: false,
            runner_done: false,
            runner_merged_ns: 0,
            created: now,
            updated: now,
            updated_ns: crate::session::now_ns(),
        });
        self.save()?;
        Ok(id)
    }

    /// Atomically appends a validated planner graph. Dependencies are positions inside the new
    /// graph, so either every row is published with correct ids or none is.
    pub(crate) fn add_graph(&mut self, planned: &[crate::task_plan::PlannedTask]) -> Result<Vec<usize>> {
        if planned.is_empty() {
            bail!("planned task graph is empty");
        }
        let first_id = self.list.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        let mut rows = Vec::new();
        let mut ids = Vec::new();
        let now = crate::session::now();
        for (index, task) in planned.iter().enumerate() {
            let position = index + 1;
            if task.title.trim().is_empty() {
                bail!("planned task {position} title is empty");
            }
            if task.depends_on.iter().any(|dep| *dep == 0 || *dep >= position) {
                bail!("planned task {position} has an invalid dependency");
            }
            let id = first_id + index;
            let blocked_by = task.depends_on.iter().map(|dep| first_id + dep - 1).collect::<Vec<_>>();
            ids.push(id);
            rows.push(Task {
                id,
                title: task.title.clone(),
                brief: task.brief.clone(),
                writes: Some(task.writes.clone()),
                checks: Some(task.checks.clone()),
                status: if blocked_by.is_empty() { Status::Queued } else { Status::Blocked },
                session: None,
                checkpoint: None,
                blocked_by,
                note: String::new(),
                runner: false,
                completed_by_agent: false,
                runner_done: false,
                runner_merged_ns: 0,
                created: now,
                updated: now,
                updated_ns: crate::session::now_ns(),
            });
        }
        self.list.extend(rows);
        self.save()?;
        Ok(ids)
    }

    fn sync_dependency_statuses(&mut self) {
        let states: Vec<(usize, Status)> = self.list.iter().map(|t| (t.id, t.status)).collect();
        for task in &mut self.list {
            let ready = !task.blocked_by.is_empty()
                && task.blocked_by.iter().all(|dep| states.iter().any(|(id, status)| id == dep && *status == Status::Done));
            let incomplete = task.blocked_by.iter().any(|dep| !states.iter().any(|(id, status)| id == dep && *status == Status::Done));
            let desired = match task.status {
                Status::Blocked if ready => Some(Status::Queued),
                Status::Queued if incomplete => Some(Status::Blocked),
                _ => None,
            };
            if let Some(desired) = desired {
                task.status = desired;
                touch(task);
            }
        }
    }

    fn apply_status(&mut self, id: usize, status: Status, agent: bool) -> Result<()> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        task.status = status;
        if status == Status::Active && !agent {
            task.runner = false;
        }
        task.completed_by_agent = status == Status::Done && agent;
        task.runner_done = false;
        task.runner_merged_ns = 0;
        touch(task);
        self.sync_dependency_statuses();
        Ok(())
    }

    pub fn set_status(&mut self, id: usize, status: Status) -> Result<()> {
        self.apply_status(id, status, false)?;
        self.save()
    }

    pub(crate) fn set_agent_status(&mut self, id: usize, status: Status) -> Result<()> {
        self.apply_status(id, status, true)?;
        self.save()
    }

    /// The first queued task whose dependencies are all done, excluding ids this run already tried.
    pub fn next_ready_excluding(&self, skip: &[usize], busy_sessions: &[String]) -> Option<usize> {
        self.list
            .iter()
            .find(|t| {
                t.status == Status::Queued
                    && !skip.contains(&t.id)
                    && !t.session.as_ref().is_some_and(|session| busy_sessions.contains(session))
                    && t.blocked_by.iter().all(|dep| self.list.iter().any(|d| d.id == *dep && d.status == Status::Done))
            })
            .map(|t| t.id)
    }

    /// Atomically claim a ready task for one durable session.
    pub fn claim(&mut self, id: usize, session: &str) -> Result<()> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        if task.status != Status::Queued {
            bail!("task {id} is {}, not queued", task.status.name());
        }
        task.status = Status::Active;
        task.session = Some(session.into());
        task.runner = true;
        touch(task);
        self.save()
    }

    /// Finish a task the runner still owns. Returns false when the task was cancelled, detached
    /// or the worker already recorded its own outcome, so user state is never overwritten.
    pub fn finish_active(&mut self, id: usize, status: Status, note: &str) -> Result<bool> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { return Ok(false) };
        if task.status != Status::Active || !task.runner {
            return Ok(false);
        }
        task.status = status;
        task.note = note.into();
        task.runner = false;
        task.completed_by_agent = false;
        task.runner_done = status == Status::Done;
        if status != Status::Done {
            task.runner_merged_ns = 0;
        }
        touch(task);
        self.sync_dependency_statuses();
        self.save()?;
        Ok(true)
    }

    /// Record that a runner's isolated diff is now present in the live workspace. The queue is
    /// saved before validation drops the merge locks, so undo can distinguish a merge already
    /// captured by a checkpoint from one that the restore removes.
    pub(crate) fn mark_runner_merged(&mut self, id: usize) -> Result<()> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        if task.status == Status::Active && task.runner {
            task.runner_merged_ns = crate::session::now_ns();
            touch(task);
            self.save()?;
        }
        Ok(())
    }

    /// Requeue runner validations whose merged state a workspace restore removes. They are still
    /// active in the queue, but their post-merge completion must not be accepted afterward.
    pub(crate) fn requeue_unfinished_merges_after(&mut self, time_ns: u64, note: &str) -> Result<Vec<usize>> {
        let mut ids = Vec::new();
        for task in &mut self.list {
            if task.status == Status::Active && task.runner && task.runner_merged_ns >= time_ns && task.runner_merged_ns != 0 {
                task.status = Status::Queued;
                task.note = note.into();
                task.runner = false;
                task.runner_merged_ns = 0;
                touch(task);
                ids.push(task.id);
            }
        }
        if !ids.is_empty() {
            self.sync_dependency_statuses();
            self.save()?;
        }
        Ok(ids)
    }

    /// Requeue agent- or runner-completed tasks whose completion happened after a checkpoint.
    /// Undo restores the whole workspace, so those completed changes no longer exist even when
    /// they touched unrelated files; keeping them marked done would lose the work silently.
    pub(crate) fn requeue_completed_after(&mut self, time_ns: u64, note: &str) -> Result<Vec<RequeuedCompletion>> {
        let mut before = Vec::new();
        for task in &mut self.list {
            let updated_ns = if task.updated_ns == 0 { task.updated.saturating_mul(1_000_000_000) } else { task.updated_ns };
            let completed_ns = if task.runner_done && task.runner_merged_ns != 0 { task.runner_merged_ns } else { updated_ns };
            if task.status == Status::Done && (task.completed_by_agent || task.runner_done) && completed_ns >= time_ns {
                before.push(task.clone());
                task.status = Status::Queued;
                task.note = note.into();
                task.completed_by_agent = false;
                task.runner_done = false;
                task.runner_merged_ns = 0;
                touch(task);
            }
        }
        if before.is_empty() {
            return Ok(Vec::new());
        }
        self.sync_dependency_statuses();
        // Dependency reconciliation can immediately block a requeued dependent. Capture the row
        // only after that reconciliation, or redo mistakes its untouched state for user interference.
        let requeued = before
            .into_iter()
            .filter_map(|before| {
                self.list.iter().find(|task| task.id == before.id).cloned().map(|after| RequeuedCompletion { before, after })
            })
            .collect::<Vec<_>>();
        self.save()?;
        Ok(requeued)
    }

    /// Restore completions captured by undo when redo puts their workspace changes back. A row
    /// the user or a runner has touched since the requeue is left alone.
    pub(crate) fn restore_requeued(&mut self, entries: &[RequeuedCompletion]) -> Result<Vec<usize>> {
        let mut restored = Vec::new();
        // Redo makes the work present in the live workspace now. Keeping the original completion
        // time would make a later rewind to the pre-redo checkpoint miss that the files were gone there.
        let redone_ns = crate::session::now_ns();
        let redone = crate::session::now();
        for entry in entries {
            let Some(task) = self.list.iter_mut().find(|t| t.id == entry.before.id) else { continue };
            let untouched = task.status == entry.after.status
                && task.note == entry.after.note
                && task.completed_by_agent == entry.after.completed_by_agent
                && task.runner_done == entry.after.runner_done
                && task.runner_merged_ns == entry.after.runner_merged_ns
                && task.runner == entry.after.runner
                && task.updated_ns == entry.after.updated_ns;
            if untouched {
                task.status = entry.before.status;
                task.note = entry.before.note.clone();
                task.completed_by_agent = entry.before.completed_by_agent;
                task.runner_done = entry.before.runner_done;
                task.runner_merged_ns = if entry.before.runner_done { redone_ns } else { 0 };
                task.updated = redone;
                task.updated_ns = redone_ns;
                restored.push(task.id);
            }
        }
        if !restored.is_empty() {
            self.sync_dependency_statuses();
            self.save()?;
        }
        Ok(restored)
    }

    /// Requeue a task a worker marked done when the worker process then failed. The exit status
    /// means the completion cannot be trusted, even though the queue transition itself succeeded.
    pub fn requeue_worker_done(&mut self, id: usize, session: &str, note: &str) -> Result<bool> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        if task.status != Status::Done || task.session.as_deref() != Some(session) || !task.completed_by_agent {
            return Ok(false);
        }
        task.status = Status::Queued;
        task.note = note.into();
        task.completed_by_agent = false;
        task.runner_done = false;
        task.runner_merged_ns = 0;
        touch(task);
        self.sync_dependency_statuses();
        self.save()?;
        Ok(true)
    }

    pub fn attach(&mut self, id: usize, session: Option<String>, checkpoint: Option<usize>) -> Result<()> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        task.session = session;
        task.checkpoint = checkpoint;
        // Manual attachment/detachment takes ownership away from the runner. This prevents
        // automatic recovery from starting a second worker when the detached one may still run.
        task.runner = false;
        touch(task);
        self.save()
    }

    pub fn remove(&mut self, id: usize) -> Result<()> {
        let before = self.list.len();
        self.list.retain(|t| t.id != id);
        if self.list.len() == before {
            bail!("no task {id}");
        }
        let states: Vec<(usize, Status)> = self.list.iter().map(|t| (t.id, t.status)).collect();
        for t in &mut self.list {
            let depended = t.blocked_by.contains(&id);
            t.blocked_by.retain(|d| *d != id);
            let remaining_done = t.blocked_by.iter().all(|dep| states.iter().any(|(task, status)| task == dep && *status == Status::Done));
            if depended && remaining_done && t.status == Status::Blocked {
                t.status = Status::Queued;
                touch(t);
            }
        }
        self.save()
    }

    pub fn render(&self) -> String {
        use std::fmt::Write;
        if self.list.is_empty() {
            return "no tasks".into();
        }
        let mut out = String::new();
        for t in &self.list {
            let deps = if t.blocked_by.is_empty() {
                String::new()
            } else {
                format!(" blocked-by={}", t.blocked_by.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(","))
            };
            let session = t.session.as_deref().map(|s| format!(" session={s}")).unwrap_or_default();
            let checkpoint = t.checkpoint.map(|c| format!(" checkpoint={c}")).unwrap_or_default();
            let _ = writeln!(out, "{}  {:9}  {}{}{}{}", t.id, t.status.name(), t.title, deps, session, checkpoint);
        }
        out.trim_end().into()
    }

    /// Exact details of one row. The compact queue remains one line per task; planner briefs are
    /// inspectable here rather than making every queue listing long.
    pub fn detail(&self, id: usize) -> Result<String> {
        use std::fmt::Write;
        let t = self.list.iter().find(|t| t.id == id).with_context(|| format!("no task {id}"))?;
        let title = crate::tools::clean_terminal(&t.title);
        let mut out = format!("id: {}\nstatus: {}\ntitle: {}", t.id, t.status.name(), title);
        if !t.brief.trim().is_empty() {
            let _ = write!(out, "\nbrief:\n{}", crate::tools::clean_terminal(t.brief.trim()));
        }
        if let Some(writes) = &t.writes {
            let shown = if writes.is_empty() { "(read-only)".into() } else { writes.join(", ") };
            let _ = write!(out, "\nwrites: {}", crate::tools::clean_terminal(&shown));
        }
        if let Some(checks) = &t.checks {
            for file in &checks.files {
                let _ = write!(out, "\ncheck: exact {} = {:?}", crate::tools::clean_terminal(&file.path), file.exact);
            }
            if !checks.shell.trim().is_empty() {
                let _ = write!(out, "\ncheck: shell `{}`", crate::tools::clean_terminal(checks.shell.trim()));
            }
        }
        if !t.blocked_by.is_empty() {
            let _ = write!(out, "\nblocked-by: {}", t.blocked_by.iter().map(usize::to_string).collect::<Vec<_>>().join(","));
        }
        if let Some(session) = &t.session {
            let _ = write!(out, "\nsession: {session}");
        }
        if let Some(checkpoint) = t.checkpoint {
            let _ = write!(out, "\ncheckpoint: {checkpoint}");
        }
        if !t.note.trim().is_empty() {
            let _ = write!(out, "\nnote: {}", crate::tools::clean_terminal(t.note.trim()));
        }
        Ok(out)
    }
}

pub struct TaskTool;

#[derive(Deserialize)]
struct TaskArgs {
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    id: Option<usize>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    brief: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    blocked_by: Vec<usize>,
}

fn parse_status(s: &str) -> Result<Status> {
    Ok(match s {
        "queued" => Status::Queued,
        "active" => Status::Active,
        "blocked" => Status::Blocked,
        "done" => Status::Done,
        "cancelled" => Status::Cancelled,
        other => bail!("status must be queued, active, blocked, done or cancelled, not `{other}`"),
    })
}

impl crate::tools::Tool for TaskTool {
    fn spec(&self) -> crate::message::ToolSpec {
        crate::tools::spec(
            "tasks",
            "Manage this workspace's persistent task queue, which survives across sessions. Use `list` to inspect; \
             `add` with a title, optional self-contained brief and optional blocked_by ids; `status` with id and queued/active/blocked/done/cancelled. \
             This is for durable user-visible tasks. Use `plan` for the short checklist inside the current task.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "add", "status"]},
                    "id": {"type": "integer"},
                    "title": {"type": "string"},
                    "brief": {"type": "string"},
                    "status": {"type": "string", "enum": ["queued", "active", "blocked", "done", "cancelled"]},
                    "blocked_by": {"type": "array", "items": {"type": "integer"}}
                }
            }),
        )
    }

    fn effect(&self, input: &serde_json::Value) -> crate::tools::Effect {
        match input.get("action").and_then(serde_json::Value::as_str).unwrap_or("list") {
            "list" => crate::tools::Effect::Read,
            _ => crate::tools::Effect::Write,
        }
    }

    fn title(&self, input: &serde_json::Value) -> String {
        format!("tasks {}", input.get("action").and_then(serde_json::Value::as_str).unwrap_or("list"))
    }

    fn run<'a>(
        &'a self,
        input: serde_json::Value,
        cx: &'a crate::tools::Ctx,
    ) -> futures_util::future::BoxFuture<'a, Result<crate::tools::Outcome>> {
        Box::pin(async move {
            let Some(project) = &cx.project else { bail!("persistent tasks are unavailable here") };
            let a: TaskArgs = crate::tools::args(input)?;
            let action = a.action.as_deref().unwrap_or("list");
            if std::env::var_os("EVIQ_TASKS_DIR").is_some() && action == "status" && a.status.as_deref() == Some("done") {
                // Parallel workers must not close the central task before their private diff is
                // merged. Their normal `tasks done` action therefore becomes durable completion
                // proof in the private copy, which the runner converts into central completion.
                if !record_parallel_completion(&cx.root, a.id)? {
                    let expected = std::env::var("EVIQ_PARALLEL_TASK").unwrap_or_else(|_| "assigned".into());
                    return Ok(crate::tools::Outcome::fail(format!("use the exact parallel task id {expected}")));
                }
                return Ok(crate::tools::Outcome::ok("task completion recorded for the parallel runner", "task completion recorded"));
            }
            let mut tasks = Tasks::open(&queue_dir_in_root(project, &cx.root))?;
            let text = match action {
                "list" => tasks.render(),
                "add" => {
                    let title = a.title.as_deref().unwrap_or("");
                    let id = tasks.add_with_brief(title, a.brief.as_deref().unwrap_or(""), a.blocked_by)?;
                    format!("task {id} added\n{}", tasks.render())
                }
                "status" => {
                    let id = a.id.context("`id` is required")?;
                    let status = parse_status(a.status.as_deref().context("`status` is required")?)?;
                    tasks.set_agent_status(id, status)?;
                    format!("task {id} {}\n{}", status.name(), tasks.render())
                }
                other => bail!("unknown tasks action `{other}`"),
            };
            Ok(crate::tools::Outcome::ok(text.clone(), text.lines().next().unwrap_or("tasks").to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn file_lock_releases_while_open_file_description_is_still_referenced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let guard = FileLock::try_acquire(&path, "test").unwrap();
        let inherited = guard._file.try_clone().unwrap();
        assert!(FileLock::try_acquire(&path, "test").is_err());

        drop(guard);

        let next = FileLock::try_acquire(&path, "test").unwrap();
        drop(inherited);
        assert!(FileLock::try_acquire(&path, "test").is_err());
        drop(next);
    }

    #[test]
    fn nested_parallel_roots_do_not_share_the_outer_queue() {
        let project = std::path::Path::new("/project");
        let outer = std::path::Path::new("/outer");
        let nested = std::path::Path::new("/nested");
        let redirected = std::path::Path::new("/redirected");
        assert_eq!(queue_dir_choice(project, outer, Some(redirected.to_path_buf()), Some(outer.to_path_buf())), redirected);
        assert_eq!(queue_dir_choice(project, nested, Some(redirected.to_path_buf()), Some(outer.to_path_buf())), project);
        assert_eq!(queue_dir_choice(project, nested, Some(redirected.to_path_buf()), None), redirected);
    }

    #[test]
    fn write_scopes_distinguish_files_and_directories() {
        assert_eq!(normalize_write_scope("src/", "write").unwrap(), "src/");
        assert_eq!(normalize_write_scope("src/lib.rs", "write").unwrap(), "src/lib.rs");
        let scopes = vec!["src/".to_string(), "exact.txt".to_string()];
        assert!(path_in_write_scope("src/lib.rs", &scopes));
        assert!(!path_in_write_scope("src", &scopes));
        assert!(!path_in_write_scope("src2/lib.rs", &scopes));
        assert!(path_in_write_scope("exact.txt", &scopes));
        assert!(!path_in_write_scope("exact.txt/more", &scopes));
        assert!(dir_in_write_scope("src/new", &scopes));
        assert!(!dir_in_write_scope("exact.txt", &scopes));
        assert!(dir_in_write_scope("src", &["src/new.txt".to_string()]));
        assert!(dir_in_write_scope("src/nested", &["src/nested/new.txt".to_string()]));
        assert!(!dir_in_write_scope("src", &["src".to_string()]));
        assert!(!dir_in_write_scope("src2", &["src/".to_string()]));
        assert!(dir_replacement_in_write_scope("src", &["src".to_string()]));
        assert!(dir_replacement_in_write_scope("src", &[".".to_string()]));
        assert!(!dir_replacement_in_write_scope("src", &["src/".to_string()]));
        assert!(dir_replacement_in_write_scope("src/new", &["src/".to_string()]));
        assert!(!dir_replacement_in_write_scope("src", &["src/deep/".to_string()]));
        assert!(!dir_replacement_in_write_scope("src", &["src/new.txt".to_string()]));
        assert!(!dir_replacement_in_write_scope("src2", &["src/".to_string()]));
    }

    #[test]
    fn detail_strips_terminal_controls() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let id = tasks.add_with_brief("safe", "before\x1b[2Jafter\rprogress", vec![]).unwrap();
        let detail = tasks.detail(id).unwrap();
        assert!(!detail.contains('\x1b'), "{detail:?}");
        assert!(detail.contains("progress"), "{detail:?}");
    }

    #[test]
    fn dependencies_unblock_when_done() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let a = tasks.add("first", vec![]).unwrap();
        let b = tasks.add("second", vec![a]).unwrap();
        assert_eq!(tasks.list[1].status, Status::Blocked);
        tasks.set_status(a, Status::Done).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == b).unwrap().status, Status::Queued);
    }

    #[test]
    fn explicit_block_without_dependencies_stays_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let a = tasks.add("first", vec![]).unwrap();
        tasks.set_status(a, Status::Blocked).unwrap();
        assert_eq!(tasks.list[0].status, Status::Blocked);
    }

    #[test]
    fn removing_last_blocker_unblocks_dependent() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let a = tasks.add("first", vec![]).unwrap();
        let b = tasks.add("second", vec![a]).unwrap();
        tasks.remove(a).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == b).unwrap().status, Status::Queued);
    }

    #[test]
    fn claiming_and_finishing_are_session_bound() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let a = tasks.add("first", vec![]).unwrap();
        assert_eq!(tasks.next_ready_excluding(&[], &[]), Some(a));
        tasks.claim(a, "session-a").unwrap();
        assert_eq!(tasks.next_ready_excluding(&[], &[]), None);
        assert!(tasks.claim(a, "again").is_err());
        assert!(tasks.finish_active(a, Status::Done, "").unwrap());
        assert!(!tasks.finish_active(a, Status::Done, "").unwrap(), "an already-finished task is not overwritten");
        assert!(!tasks.finish_active(999, Status::Done, "").unwrap(), "a removed task is already superseded");
        assert_eq!(tasks.list[0].session.as_deref(), Some("session-a"));
    }

    #[test]
    fn removing_one_prerequisite_unblocks_when_the_rest_are_done() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let done = tasks.add("done prerequisite", vec![]).unwrap();
        let reopened = tasks.add("reopened prerequisite", vec![]).unwrap();
        let dependent = tasks.add("dependent", vec![done, reopened]).unwrap();
        tasks.set_status(done, Status::Done).unwrap();
        tasks.set_agent_status(reopened, Status::Done).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == dependent).unwrap().status, Status::Queued);
        tasks.set_agent_status(reopened, Status::Queued).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == dependent).unwrap().status, Status::Blocked);
        tasks.remove(reopened).unwrap();
        assert_eq!(tasks.list.iter().find(|t| t.id == dependent).unwrap().status, Status::Queued);
    }

    #[test]
    fn manual_done_is_not_requeued_as_worker_completion() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let id = tasks.add("manual decision", vec![]).unwrap();
        tasks.claim(id, "session-a").unwrap();
        tasks.set_status(id, Status::Done).unwrap();
        assert!(!tasks.requeue_worker_done(id, "session-a", "worker failed").unwrap());
        assert_eq!(tasks.list[0].status, Status::Done);

        tasks.set_status(id, Status::Active).unwrap();
        tasks.set_agent_status(id, Status::Done).unwrap();
        assert!(tasks.requeue_worker_done(id, "session-a", "worker failed").unwrap());
        assert_eq!(tasks.list[0].status, Status::Queued);
    }

    #[test]
    fn redo_does_not_overwrite_a_requeued_task_that_was_touched() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let id = tasks.add("runner work", vec![]).unwrap();
        tasks.claim(id, "session-a").unwrap();
        tasks.finish_active(id, Status::Done, "merged").unwrap();
        let entries = tasks.requeue_completed_after(0, "requeued by undo").unwrap();
        assert_eq!(entries.len(), 1);
        tasks.list[0].note = "user changed the requeued row".into();
        assert!(tasks.restore_requeued(&entries).unwrap().is_empty());
        assert_eq!(tasks.list[0].status, Status::Queued);
    }

    #[test]
    fn runner_undo_ordering_uses_merge_time_not_late_validation_completion() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let merged_before = tasks.add("merged before checkpoint", vec![]).unwrap();
        let merged_after = tasks.add("merged after checkpoint", vec![]).unwrap();
        for id in [merged_before, merged_after] {
            tasks.claim(id, "session-a").unwrap();
            tasks.finish_active(id, Status::Done, "merged").unwrap();
        }
        tasks.list.iter_mut().find(|t| t.id == merged_before).unwrap().runner_merged_ns = 10;
        tasks.list.iter_mut().find(|t| t.id == merged_after).unwrap().runner_merged_ns = 30;
        let entries = tasks.requeue_completed_after(20, "requeued by undo").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].before.id, merged_after);
        assert_eq!(tasks.list.iter().find(|t| t.id == merged_before).unwrap().status, Status::Done);
    }

    #[test]
    fn redo_restores_completed_dependency_chains() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let prerequisite = tasks.add("prerequisite", vec![]).unwrap();
        let dependent = tasks.add("dependent", vec![prerequisite]).unwrap();
        tasks.set_agent_status(prerequisite, Status::Done).unwrap();
        tasks.set_agent_status(dependent, Status::Done).unwrap();

        let entries = tasks.requeue_completed_after(0, "requeued by undo").unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(tasks.list.iter().find(|t| t.id == prerequisite).unwrap().status, Status::Queued);
        assert_eq!(tasks.list.iter().find(|t| t.id == dependent).unwrap().status, Status::Blocked);
        assert_eq!(entries.iter().find(|entry| entry.before.id == dependent).unwrap().after.status, Status::Blocked);

        let mut restored = tasks.restore_requeued(&entries).unwrap();
        restored.sort_unstable();
        assert_eq!(restored, vec![prerequisite, dependent]);
        assert_eq!(tasks.list.iter().find(|t| t.id == prerequisite).unwrap().status, Status::Done);
        assert_eq!(tasks.list.iter().find(|t| t.id == dependent).unwrap().status, Status::Done);
    }

    #[test]
    fn detached_active_tasks_are_not_finished_by_the_runner() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let id = tasks.add("detached work", vec![]).unwrap();
        tasks.claim(id, "session-a").unwrap();
        tasks.attach(id, None, None).unwrap();
        assert!(!tasks.finish_active(id, Status::Queued, "worker exited").unwrap());
        assert_eq!(tasks.list[0].status, Status::Active);
    }

    #[test]
    fn worker_active_update_keeps_runner_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Tasks::open(dir.path()).unwrap();
        let id = tasks.add("worker progress", vec![]).unwrap();
        tasks.claim(id, "session-a").unwrap();
        tasks.set_agent_status(id, Status::Active).unwrap();
        assert!(tasks.list[0].runner);
        assert!(tasks.finish_active(id, Status::Queued, "worker exited").unwrap());
        assert_eq!(tasks.list[0].status, Status::Queued);
    }

    #[test]
    fn opens_are_serialized() {
        let dir = tempfile::tempdir().unwrap();
        let first = Tasks::open(dir.path()).unwrap();
        let dir_path = dir.path().to_path_buf();
        let started = std::thread::spawn(move || Tasks::open(&dir_path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!started.is_finished());
        drop(first);
        let second = started.join().unwrap();
        drop(second);
    }
}
