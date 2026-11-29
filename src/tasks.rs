//! A small persistent task manager for work that spans prompts and sessions.
//!
//! This is intentionally local and boring: one JSON file per workspace, no daemon, no network.
//! Agent-visible checklists remain the `plan` tool; these tasks are the user's durable queue.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: usize,
    pub title: String,
    pub status: Status,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub checkpoint: Option<usize>,
    #[serde(default)]
    pub blocked_by: Vec<usize>,
    #[serde(default)]
    pub note: String,
    pub created: u64,
    pub updated: u64,
}

pub struct Tasks {
    path: PathBuf,
    pub list: Vec<Task>,
    _lock: TaskLock,
}

struct TaskLock {
    path: PathBuf,
}

impl TaskLock {
    fn acquire(project: &Path) -> Result<Self> {
        let path = project.join("tasks.lock");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let start = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(30));
                    if stale {
                        let _ = std::fs::remove_file(&path);
                    } else if start.elapsed() > std::time::Duration::from_secs(5) {
                        bail!("another Eviq process is updating {}", path.display());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(e).with_context(|| format!("locking {}", path.display())),
            }
        }
    }
}

impl Drop for TaskLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Tasks {
    pub fn open(project: &Path) -> Result<Self> {
        let _lock = TaskLock::acquire(project)?;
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
            status,
            session: None,
            checkpoint: None,
            blocked_by,
            note: String::new(),
            created: now,
            updated: now,
        });
        self.save()?;
        Ok(id)
    }

    pub fn set_status(&mut self, id: usize, status: Status) -> Result<()> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        task.status = status;
        task.updated = crate::session::now();
        let blocked: Vec<usize> = self
            .list
            .iter()
            .filter(|t| {
                t.status == Status::Blocked
                    && !t.blocked_by.is_empty()
                    && t.blocked_by.iter().all(|dep| self.list.iter().any(|d| d.id == *dep && d.status == Status::Done))
            })
            .map(|t| t.id)
            .collect();
        for id in blocked {
            if let Some(t) = self.list.iter_mut().find(|t| t.id == id) {
                t.status = Status::Queued;
                t.updated = crate::session::now();
            }
        }
        self.save()
    }

    pub fn attach(&mut self, id: usize, session: Option<String>, checkpoint: Option<usize>) -> Result<()> {
        let Some(task) = self.list.iter_mut().find(|t| t.id == id) else { bail!("no task {id}") };
        task.session = session;
        task.checkpoint = checkpoint;
        task.updated = crate::session::now();
        self.save()
    }

    pub fn remove(&mut self, id: usize) -> Result<()> {
        let before = self.list.len();
        self.list.retain(|t| t.id != id);
        if self.list.len() == before {
            bail!("no task {id}");
        }
        for t in &mut self.list {
            let depended = t.blocked_by.contains(&id);
            t.blocked_by.retain(|d| *d != id);
            if depended && t.blocked_by.is_empty() && t.status == Status::Blocked {
                t.status = Status::Queued;
                t.updated = crate::session::now();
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
             `add` with a title and optional blocked_by ids; `status` with id and queued/active/blocked/done/cancelled. \
             This is for durable user-visible tasks. Use `plan` for the short checklist inside the current task.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "add", "status"]},
                    "id": {"type": "integer"},
                    "title": {"type": "string"},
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
            let mut tasks = Tasks::open(project)?;
            let action = a.action.as_deref().unwrap_or("list");
            let text = match action {
                "list" => tasks.render(),
                "add" => {
                    let title = a.title.as_deref().unwrap_or("");
                    let id = tasks.add(title, a.blocked_by)?;
                    format!("task {id} added\n{}", tasks.render())
                }
                "status" => {
                    let id = a.id.context("`id` is required")?;
                    let status = parse_status(a.status.as_deref().context("`status` is required")?)?;
                    tasks.set_status(id, status)?;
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
