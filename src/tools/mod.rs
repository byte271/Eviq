//! Tools the model can call. Each declares its effect so policy can be decided before it runs.

mod browser;
pub mod computer;
mod diag;
mod fs;
mod jobs;
mod meta;
mod outline;
mod patch;
mod readonly;
mod repair;
mod search;
mod shell;
pub(crate) use shell::writes_git;
mod syntax;
pub(crate) mod web;

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cancel::Cancel;
use crate::message::ToolSpec;
use crate::snapshot::Digest;

pub use diag::test_command;
pub(crate) use diag::{checker_at as diag_checker, new_errors, type_errors};
pub use fs::line_delta;
pub use jobs::Jobs;
pub use meta::{FOCUS_BUDGET, render_plan};
pub(crate) use outline::pattern as outline_pattern;
pub use patch::{apply_update_text, patch_paths, patch_text};
pub use readonly::is_read_only;
pub(crate) use readonly::{command_segments, command_words};
pub(crate) use shell::clean as clean_terminal;
pub use web::{WebSearch, host};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Read,
    Write,
    Exec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Active,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    pub status: Status,
}

/// Something the model wants kept in view for the rest of the task: a `fact` it established, a
/// `decision` it made, or a `constraint` it must respect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub kind: String,
    pub text: String,
}

/// Mutable state the tools share with the agent, persisted through the session log.
#[derive(Default)]
pub struct State {
    pub plan: Vec<Step>,
    pub focus: BTreeSet<String>,
    /// Content digest of each file as the model last saw it in full.
    pub seen: HashMap<PathBuf, Digest>,
    /// Read files whose cached digest must not suppress one fresh view after a reset.
    pub force_view: BTreeSet<PathBuf>,
    pub notes: Vec<Note>,
}

pub struct Ctx {
    pub root: PathBuf,
    pub state: Arc<Mutex<State>>,
    pub cancel: Cancel,
    pub jobs: Arc<Jobs>,
    /// Plain file output for small-model exact editing rather than anchored editing.
    pub small: bool,
    /// A private HOME for subagent shells. Main-agent commands keep the user's real HOME.
    pub home: Option<PathBuf>,
    /// Per-workspace data directory for persistent tasks; absent in tests and ephemeral agents.
    pub project: Option<PathBuf>,
}

impl Ctx {
    /// Resolves a model-supplied path lexically (no symlink resolution).
    pub fn path(&self, p: &str) -> PathBuf {
        let p = p.trim();
        let joined = if Path::new(p).is_absolute() { PathBuf::from(p) } else { self.root.join(p) };
        let mut out = PathBuf::new();
        for c in joined.components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                c => out.push(c),
            }
        }
        out
    }

    pub fn readable(&self, p: &str) -> Result<PathBuf> {
        let path = self.path(p);
        path.canonicalize().map_err(|e| anyhow!("{}: {e}", self.rel(&path)))
    }

    pub fn read_target<'a>(name: &str, input: &'a Value) -> Option<&'a str> {
        match name {
            "read" => input.get("path").and_then(Value::as_str),
            "find" | "grep" | "outline" => Some(input.get("path").and_then(Value::as_str).unwrap_or(".")),
            _ => None,
        }
    }

    pub fn write_targets(&self, name: &str, input: &Value) -> Option<Result<Vec<PathBuf>>> {
        let paths = match name {
            "edit" | "write" => vec![input.get("path").and_then(Value::as_str)?.to_owned()],
            "apply_patch" => match patch::checked_patch_paths(patch_text(input)) {
                Ok(paths) => paths,
                Err(err) => return Some(Err(err)),
            },
            _ => return None,
        };
        Some((|| {
            let paths: Vec<_> = paths.iter().map(|path| self.writable(path)).collect::<Result<_>>()?;
            if paths.iter().collect::<BTreeSet<_>>().len() != paths.len() {
                bail!("the patch targets the same location more than once");
            }
            Ok(paths)
        })())
    }

    /// Like `path`, but only inside the workspace, where the time machine can undo changes.
    pub fn writable(&self, p: &str) -> Result<PathBuf> {
        let path = self.path(p);
        if !path.starts_with(&self.root) || path == self.root {
            bail!("{p} is outside the workspace; Eviq only writes where it can rewind");
        }
        crate::snapshot::reject_link_parents(&self.root, &path)?;
        if path.strip_prefix(&self.root)?.components().any(|c| c.as_os_str() == ".git") {
            bail!("refusing to write repository metadata: {p}");
        }
        match std::fs::symlink_metadata(&path) {
            Ok(m) if !m.is_file() || m.len() > crate::snapshot::MAX_FILE => {
                bail!("{p} must be a regular file within the snapshot size limit");
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        for existing in path.ancestors() {
            match existing.canonicalize() {
                Ok(real) if real == existing => break,
                Ok(_) => bail!("refusing to write through a redirected path: {p}"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && existing != self.root => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(path)
    }

    pub fn recheck_write(&self, path: &Path) -> Result<()> {
        let raw = path.to_str().ok_or_else(|| anyhow!("The write target is not UTF-8."))?;
        if self.writable(raw)? != path {
            bail!("The write target changed; try again to review its location.");
        }
        Ok(())
    }

    pub fn rel(&self, p: &Path) -> String {
        p.strip_prefix(&self.root).map_or_else(|_| p.display().to_string(), |r| r.display().to_string())
    }

    /// Locks the live workspace against a concurrent persistent-task merge. Isolated worker
    /// copies share the central project directory through `EVIQ_PROJECT_DIR`, but it is not keyed
    /// by their root; they must not serialize their private copies with the live workspace.
    pub fn lock_live_workspace_write(&self) -> Result<Option<crate::tasks::FileLock>> {
        let Some(project) = &self.project else { return Ok(None) };
        let key = blake3::hash(self.root.as_os_str().as_encoded_bytes()).to_hex();
        if project.file_name().and_then(|n| n.to_str()) != Some(&key[..16]) {
            return Ok(None);
        }
        crate::tasks::lock_workspace_write(project).map(Some)
    }

    /// Files automatically attached to a request must stay inside the workspace.
    pub fn attachment(&self, rel: &str, limit: u64) -> Result<Vec<u8>> {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.writable(rel)?;
        let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > limit {
            bail!("not a regular file within the remaining {limit}-byte budget");
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            bail!("file grew beyond the remaining budget");
        }
        Ok(bytes)
    }
}

pub(crate) fn scoped_file(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Outcome {
    /// What the model sees.
    pub content: String,
    /// One line that stands in for `content` once the turn is folded, and in the UI.
    pub summary: String,
    pub error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<Diff>,
    /// `(media type, base64)` shown to the model after the tool results, e.g. a screenshot.
    #[serde(skip)]
    pub image: Option<(String, String)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diff {
    pub path: String,
    pub before: String,
    pub after: String,
}

impl Outcome {
    pub fn ok(content: impl Into<String>, summary: impl Into<String>) -> Self {
        Self { content: content.into(), summary: summary.into(), ..Self::default() }
    }

    pub fn fail(msg: impl Into<String>) -> Self {
        let content = msg.into();
        let summary = content.lines().next().unwrap_or("error").chars().take(160).collect();
        Self { content, summary, error: true, ..Self::default() }
    }
}

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn effect(&self, input: &Value) -> Effect;
    /// Short human-readable description of a call, e.g. `read src/main.rs`.
    fn title(&self, input: &Value) -> String;
    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>>;
}

pub fn args<T: DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|e| anyhow!("invalid arguments: {e}"))
}

pub fn str_arg<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn spec(name: &str, description: &str, schema: Value) -> ToolSpec {
    ToolSpec { name: name.into(), description: description.trim().into(), schema }
}

#[derive(Clone)]
pub struct Toolbox {
    tools: Vec<Arc<dyn Tool>>,
}

impl Toolbox {
    pub fn standard() -> Self {
        Self {
            tools: vec![
                Arc::new(fs::Read),
                Arc::new(fs::Find),
                Arc::new(search::Search),
                Arc::new(fs::Grep),
                Arc::new(outline::Outline),
                Arc::new(crate::recall::RecallTool),
                Arc::new(diag::Diagnostics),
                Arc::new(fs::Edit),
                Arc::new(patch::ApplyPatch),
                Arc::new(fs::Write),
                Arc::new(shell::Shell),
                Arc::new(jobs::JobsTool),
                Arc::new(web::Fetch),
                Arc::new(browser::Browser),
                Arc::new(meta::Plan),
                Arc::new(meta::NoteTool),
                Arc::new(meta::Focus),
                Arc::new(crate::tasks::TaskTool),
            ],
        }
    }

    /// Workers use workspace tools only, never host control, fetch, or external MCP tools.
    pub fn for_worker(&self, writes: bool) -> Self {
        let mut tb = self.clone();
        tb.tools.retain(|t| match t.spec().name.as_str() {
            "read" | "find" | "grep" | "search" | "outline" | "focus" | "note" | "recall" => true,
            "write" | "edit" | "apply_patch" | "shell" | "diagnostics" | "jobs" | "plan" | "tasks" => writes,
            _ => false,
        });
        tb
    }

    pub fn retain(&mut self, names: &[String]) {
        self.tools.retain(|t| names.iter().any(|n| *n == t.spec().name));
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.tools.len();
        self.tools.retain(|t| t.spec().name != name);
        self.tools.len() != before
    }

    pub fn add(&mut self, tool: impl Tool + 'static) {
        self.tools.push(Arc::new(tool));
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools.iter().find(|t| t.spec().name == name).map(|t| t.as_ref())
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|t| t.spec()).collect()
    }
}

/// Workspace files that carry instructions for the model, relative to the workspace root.
/// Writing them asks first, because they steer every later session.
pub fn is_agent_config(rel: &str) -> bool {
    let first = rel.split('/').next().unwrap_or("");
    matches!(first, ".eviq" | ".claude" | ".agents") || matches!(rel, "EVIQ.md" | "AGENTS.md" | "CLAUDE.md")
}

/// Keeps the head and tail of long output, which is where errors and summaries live.
pub fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head = floor(text, half);
    let tail = ceil(text, text.len() - half);
    let skipped = text[head..tail].lines().count();
    format!("{}\n… [{skipped} lines elided] …\n{}", &text[..head], &text[tail..])
}

fn floor(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

#[cfg(test)]
pub(crate) fn test_ctx(root: &Path) -> Ctx {
    Ctx {
        root: root.to_path_buf(),
        state: Arc::default(),
        cancel: Cancel::default(),
        jobs: Arc::default(),
        small: false,
        home: None,
        project: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_workspace_lock_only_applies_to_the_keyed_root() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let key = blake3::hash(root.path().as_os_str().as_encoded_bytes()).to_hex().to_string();
        let project = data.path().join(&key[..16]);
        std::fs::create_dir_all(&project).unwrap();
        let mut cx = test_ctx(root.path());
        cx.project = Some(project);
        assert!(cx.lock_live_workspace_write().unwrap().is_some());

        let copy = tempfile::tempdir().unwrap();
        let mut isolated = test_ctx(copy.path());
        isolated.project = cx.project.clone();
        assert!(isolated.lock_live_workspace_write().unwrap().is_none());
    }
}
