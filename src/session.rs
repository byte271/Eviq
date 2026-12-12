//! Append-only session log. Replaying it reproduces the exact state, including fold epochs, so a
//! resumed session compiles byte-identical requests and keeps the provider cache warm.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::message::{Block, Message, Role, Usage};
use crate::snapshot::Digest;
use crate::tools::{Note, Step};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Checkpoint {
    pub n: usize,
    pub snap: Digest,
    /// Conversation length when the checkpoint was taken.
    pub at_msg: usize,
    pub label: String,
    /// Taken right before a user prompt (a natural rewind target).
    pub prompt: bool,
    pub time: u64,
    /// Nanosecond ordering for workspace provenance. Older logs have zero and fall back to `time`.
    #[serde(default)]
    pub time_ns: u64,
    /// Whether this snapshot describes an isolated parallel worker copy rather than the live root.
    #[serde(default)]
    pub isolated_workspace: bool,
}

impl Checkpoint {
    pub fn time_ns(&self) -> u64 {
        if self.time_ns == 0 { self.time.saturating_mul(1_000_000_000) } else { self.time_ns }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Wait,
    Run,
    View,
    Search,
    Install,
    Tool,
    Model,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Action {
    pub kind: ActionKind,
    pub name: String,
    pub time_ms: u64,
    pub duration_ms: u64,
    pub result: String,
    pub at_msg: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Record {
    Meta {
        root: PathBuf,
        created: u64,
    },
    Msg {
        m: Message,
    },
    Summary {
        id: String,
        text: String,
    },
    Checkpoint {
        c: Checkpoint,
    },
    Baseline {
        snap: Digest,
    },
    Plan {
        steps: Vec<Step>,
    },
    Focus {
        paths: BTreeSet<String>,
    },
    Fold {
        at: usize,
    },
    Drop {
        at: usize,
    },
    Truncate {
        len: usize,
    },
    Usage {
        u: Usage,
    },
    Delegated {
        u: Usage,
    },
    /// A name the user gave the session, shown in listings and accepted by `--resume`.
    Name {
        name: String,
    },
    /// The session this one was opened under as a sub-session.
    Parent {
        id: String,
    },
    /// Conversation brought in from another app; `hash` is the BLAKE3 of the source log.
    Import {
        app: String,
        source: PathBuf,
        hash: String,
    },
    /// Text Eviq adds to the latest user message (file views, the task brief).
    Append {
        text: String,
    },
    Notes {
        notes: Vec<Note>,
    },
    Action {
        action: Action,
    },
}

#[derive(Default)]
pub struct Session {
    pub id: String,
    pub created: u64,
    pub messages: Vec<Message>,
    pub summaries: HashMap<String, String>,
    pub checkpoints: Vec<Checkpoint>,
    /// Workspace state at the end of the last agent step; differences found at the next prompt
    /// were made outside Eviq.
    pub baseline: Option<Digest>,
    pub plan: Vec<Step>,
    pub focus: BTreeSet<String>,
    pub notes: Vec<Note>,
    pub imported: Option<String>,
    pub name: Option<String>,
    /// The session this one was opened under, when it is a sub-session.
    pub parent: Option<String>,
    pub fold: usize,
    pub drop: usize,
    /// Conversation length at the last fold or drop. Reasoning blocks produced before it belong
    /// to a history that has since changed.
    pub epoch: usize,
    pub usage: Usage,
    pub delegated: Usage,
    pub actions: Vec<Action>,
    /// Directory of the log, for starting sibling sessions.
    pub dir: Option<PathBuf>,
    file: Option<File>,
    _live: Option<Live>,
}

/// Says a session is running in this process; removed when the session is dropped. A marker that
/// outlives its process (a crash, a power cut, a killed terminal) is how the next start finds the
/// interrupted session.
#[derive(Serialize, Deserialize)]
struct Marker {
    pid: u32,
    /// When the process started, in kernel clock ticks (Linux), so a reused pid is not mistaken
    /// for the process that wrote the marker.
    #[serde(default)]
    since: u64,
    boot: String,
    started: u64,
}

struct Live(PathBuf);

impl Drop for Live {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn boot_id() -> String {
    #[cfg(target_os = "linux")]
    {
        fs::read_to_string("/proc/sys/kernel/random/boot_id").map(|s| s.trim().to_string()).unwrap_or_default()
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("sysctl")
            .args(["-n", "kern.boottime"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }
    #[cfg(windows)]
    String::new()
}

/// Fields of `/proc/PID/stat` after the parenthesized command name, which may contain spaces.
#[cfg(unix)]
fn proc_stat(pid: u32) -> Option<Vec<String>> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(stat.rsplit_once(')')?.1.split_whitespace().map(str::to_string).collect())
}

/// Start time of a process in clock ticks since boot (Linux), or 0 where unknown.
fn process_start(pid: u32) -> u64 {
    #[cfg(unix)]
    {
        proc_stat(pid).and_then(|f| f.get(19)?.parse().ok()).unwrap_or(0)
    }
    #[cfg(windows)]
    {
        crate::windows_process::live_process_start(pid).unwrap_or(0)
    }
}

#[cfg(unix)]
fn alive(m: &Marker) -> bool {
    if m.boot != boot_id() {
        return false;
    }
    // A killed process can linger as a zombie until its parent reaps it; it is not running.
    if proc_stat(m.pid).is_some_and(|f| matches!(f.first().map(String::as_str), Some("Z" | "X"))) {
        return false;
    }
    // SAFETY: signal 0 delivers nothing; it only asks whether the process exists.
    let exists = unsafe { libc::kill(m.pid as i32, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    exists && (m.since == 0 || process_start(m.pid) == m.since)
}

#[cfg(windows)]
fn alive(m: &Marker) -> bool {
    crate::windows_process::live_process_start(m.pid).is_some_and(|start| start == m.since)
}

/// Logs in `dir` whose process stopped without closing them, newest first.
pub fn interrupted(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(u64, PathBuf)> = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "live") {
            continue;
        }
        let Some(m) = fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Marker>(&b).ok()) else {
            let _ = fs::remove_file(&p);
            continue;
        };
        if alive(&m) {
            continue;
        }
        let log = p.with_extension("jsonl");
        if log.is_file() {
            found.push((m.started, log));
        } else {
            let _ = fs::remove_file(&p);
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|x| x.1).collect()
}

/// Session ids with a live marker owned by a currently running process. Stale markers left by
/// crashes do not count; they describe interrupted sessions rather than active users.
pub fn live_ids(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "live") {
            continue;
        }
        let Ok(m) = fs::read(&p).map(|b| serde_json::from_slice::<Marker>(&b)) else { continue };
        let Ok(m) = m else { continue };
        if alive(&m)
            && let Some(id) = p.file_stem().map(|s| s.to_string_lossy().into_owned())
        {
            out.push(id);
        }
    }
    out
}

/// Stops reporting a log as interrupted.
pub fn settle(log: &Path) {
    let _ = fs::remove_file(log.with_extension("live"));
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn now_ns() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos().min(u64::MAX as u128) as u64)
}

/// `YYYY-MM-DD HH:MM:SS` in UTC, without pulling in a date library.
pub fn timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

impl Session {
    /// An unpersisted session used by tests.
    #[cfg(test)]
    pub fn ephemeral() -> Self {
        Self { created: now(), ..Self::default() }
    }

    pub fn create(dir: &Path, root: &Path) -> Result<Self> {
        crate::snapshot::create_private_dir(dir)?;
        let created = now();
        let base = format!("{}-{:04x}", timestamp(created).replace(['-', ':'], "").replace(' ', "-"), std::process::id() & 0xffff);
        let mut options = OpenOptions::new();
        options.create_new(true).append(true);
        #[cfg(unix)]
        options.mode(0o600);
        let (id, file) = (1..)
            .map(|k| if k == 1 { base.clone() } else { format!("{base}-{k}") })
            .find_map(|id| match options.open(dir.join(format!("{id}.jsonl"))) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                r => Some(r.map(|f| (id, f))),
            })
            .expect("unbounded ids")?;
        crate::snapshot::sync_dir(dir);
        let mut s = Self { id, created, dir: Some(dir.to_path_buf()), file: Some(file), ..Self::default() };
        s.record(Record::Meta { root: root.to_path_buf(), created })?;
        Ok(s)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let mut s = Self::read(path)?;
        let mut file = OpenOptions::new().append(true).open(path)?;
        // After a torn final line, start the next record on a line of its own.
        if fs::read(path).is_ok_and(|b| b.last().is_some_and(|&c| c != b'\n')) {
            file.write_all(b"\n")?;
        }
        s.file = Some(file);
        Ok(s)
    }

    pub(crate) fn read(path: &Path) -> Result<Self> {
        let reader = BufReader::new(File::open(path).with_context(|| format!("opening {}", path.display()))?);
        let mut s = Self::read_records(reader, |i, e| eprintln!("eviq: skipping unreadable session line {}: {e}", i + 1))?;
        s.id = path.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_string();
        s.dir = path.parent().map(Path::to_path_buf);
        Ok(s)
    }

    pub(crate) fn read_records(reader: impl BufRead, mut unreadable: impl FnMut(usize, serde_json::Error)) -> Result<Self> {
        let mut s = Self::default();
        for (i, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Record>(&line) {
                Ok(r) => s.apply(r),
                // A crash can leave a torn final line; everything before it is intact.
                Err(e) => unreadable(i, e),
            }
        }
        Ok(s)
    }

    pub fn record(&mut self, r: Record) -> Result<()> {
        if let Some(f) = &mut self.file {
            let mut line = serde_json::to_string(&r)?;
            line.push('\n');
            f.write_all(line.as_bytes()).context("writing session log")?;
            // Messages, checkpoints and rewinds are commit points: once recorded they survive a
            // power cut, so a resumed session never forgets a step that already happened.
            if matches!(r, Record::Msg { .. } | Record::Checkpoint { .. } | Record::Baseline { .. } | Record::Truncate { .. }) {
                f.sync_data().context("syncing session log")?;
            }
        }
        self.apply(r);
        Ok(())
    }

    pub fn total_usage(&self) -> Usage {
        let mut usage = self.usage;
        usage.add(self.delegated);
        usage
    }

    /// Where the log is, for a persisted session.
    pub fn path(&self) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{}.jsonl", self.id)))
    }

    /// Marks the session as running here until it is dropped.
    pub fn mark_live(&mut self) {
        let Some(log) = self.path() else { return };
        let marker = log.with_extension("live");
        let pid = std::process::id();
        let m = Marker { pid, since: process_start(pid), boot: boot_id(), started: now() };
        if let Ok(json) = serde_json::to_vec(&m)
            && crate::snapshot::durable_write(&marker, &json, Some(0o600)).is_ok()
        {
            self._live = Some(Live(marker));
        }
    }

    fn apply(&mut self, r: Record) {
        match r {
            Record::Meta { created, .. } => self.created = created,
            Record::Msg { m } => self.messages.push(m),
            Record::Summary { id, text } => {
                self.summaries.insert(id, text);
            }
            Record::Checkpoint { c } => self.checkpoints.push(c),
            Record::Baseline { snap } => self.baseline = Some(snap),
            Record::Plan { steps } => self.plan = steps,
            Record::Focus { paths } => self.focus = paths,
            Record::Fold { at } => {
                self.fold = at;
                self.epoch = self.messages.len();
            }
            Record::Drop { at } => {
                self.drop = at;
                self.epoch = self.messages.len();
            }
            Record::Append { text } => match self.messages.last_mut() {
                Some(m) if m.role == Role::User => m.blocks.push(Block::Text { text }),
                _ => self.messages.push(Message::user_text(text)),
            },
            Record::Notes { notes } => self.notes = notes,
            Record::Truncate { len } => {
                self.messages.truncate(len);
                self.fold = self.fold.min(len);
                self.drop = self.drop.min(len);
                self.epoch = self.epoch.min(len);
            }
            Record::Usage { u } => self.usage.add(u),
            Record::Delegated { u } => self.delegated.add(u),
            Record::Action { action } => self.actions.push(action),
            Record::Name { name } => self.name = Some(name),
            Record::Parent { id } => self.parent = Some(id),
            Record::Import { hash, .. } => self.imported = Some(hash),
        }
    }

    pub fn checkpoint(&mut self, snap: Digest, label: String, prompt: bool) -> Result<usize> {
        let n = self.checkpoints.last().map_or(1, |c| c.n + 1);
        let c = Checkpoint {
            n,
            snap,
            at_msg: self.messages.len(),
            label,
            prompt,
            time: now(),
            time_ns: now_ns(),
            isolated_workspace: std::env::var_os("EVIQ_PARALLEL_TASK").is_some(),
        };
        self.record(Record::Checkpoint { c })?;
        Ok(n)
    }

    /// The session's name, or its first prompt, for listings.
    pub fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.messages.iter().find(|m| m.is_prompt()).map(Message::words).unwrap_or_default())
    }

    /// Deterministic resume card: the person's first message and the agent's last reply.
    /// Excerpts are cut from the log. No model writes them.
    pub fn resume_card(&self) -> String {
        let line = |text: &str| {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut end = flat.len().min(160);
            while !flat.is_char_boundary(end) {
                end -= 1;
            }
            let mut out = flat[..end].to_string();
            if end < flat.len() {
                out.push('…');
            }
            out
        };
        let first = self
            .messages
            .iter()
            .find(|m| m.is_human_prompt())
            .map(|m| line(&m.words()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(no user message)".into());
        let last = self
            .messages
            .iter()
            .rev()
            .find(|m| m.role == crate::message::Role::Assistant && !m.text().trim().is_empty())
            .map(|m| line(&m.text()))
            .unwrap_or_else(|| "(no agent reply)".into());
        format!("first: {first}\n  last: {last}\n  {} messages", self.messages.len())
    }

    /// A sub-session: a copy of this conversation that is listed under it. Work there never
    /// reaches this session's record.
    pub fn branch(&self, root: &Path) -> Result<Self> {
        let mut s = self.fork(root, self.messages.len())?;
        s.record(Record::Parent { id: self.id.clone() })?;
        Ok(s)
    }

    /// A new session beside this one holding its first `upto` messages and the state that goes
    /// with them. This session is left as it is, so both branches can be resumed.
    pub fn fork(&self, root: &Path, upto: usize) -> Result<Self> {
        let dir = self.dir.as_ref().context("this session is not persisted")?;
        let mut s = Self::create(dir, root)?;
        for m in &self.messages[..upto.min(self.messages.len())] {
            s.record(Record::Msg { m: m.clone() })?;
        }
        for (id, text) in &self.summaries {
            s.record(Record::Summary { id: id.clone(), text: text.clone() })?;
        }
        for c in self.checkpoints.iter().filter(|c| c.at_msg <= upto) {
            s.record(Record::Checkpoint { c: c.clone() })?;
        }
        for action in self.actions.iter().filter(|action| action.at_msg <= upto) {
            s.record(Record::Action { action: action.clone() })?;
        }
        if let Some(snap) = self.baseline {
            s.record(Record::Baseline { snap })?;
        }
        s.record(Record::Plan { steps: self.plan.clone() })?;
        s.record(Record::Focus { paths: self.focus.clone() })?;
        s.record(Record::Notes { notes: self.notes.clone() })?;
        s.record(Record::Fold { at: self.fold.min(upto) })?;
        s.record(Record::Drop { at: self.drop.min(upto) })?;
        Ok(s)
    }
}

/// Sessions in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    v.sort();
    v.reverse();
    v
}

/// The newest session no live process owns. `--continue` must not join a running worker or chat:
/// two writers would interleave unrelated messages and checkpoints in one transcript.
pub fn latest_closed(dir: &Path) -> Option<PathBuf> {
    let live: std::collections::HashSet<String> = live_ids(dir).into_iter().collect();
    list(dir).into_iter().find(|p| p.file_stem().and_then(|id| id.to_str()).is_some_and(|id| !live.contains(id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn new_session_logs_have_no_group_or_other_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        let session = Session::create(&sessions, dir.path()).unwrap();
        let path = session.path().unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(fs::metadata(&sessions).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(Session::open(&path).unwrap().id, session.id);
    }

    #[test]
    fn replay_reproduces_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::create(dir.path(), Path::new("/w")).unwrap();
        s.record(Record::Msg { m: Message::user_text("hello") }).unwrap();
        s.record(Record::Msg { m: Message::user_text("again") }).unwrap();
        s.record(Record::Fold { at: 1 }).unwrap();
        s.checkpoint(Digest::of(b"x"), "before".into(), true).unwrap();
        s.record(Record::Truncate { len: 1 }).unwrap();
        let path = list(dir.path()).remove(0);
        let r = Session::open(&path).unwrap();
        assert_eq!(r.messages.len(), 1);
        assert_eq!(r.fold, 1);
        assert_eq!(r.checkpoints[0].n, 1);
        assert_eq!(r.title(), "hello");
    }

    #[test]
    fn reasoning_details_round_trip_and_legacy_messages_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::create(dir.path(), Path::new("/w")).unwrap();
        let details = Block::OpenAiReasoningDetails { details: vec![json!({"type": "reasoning.encrypted", "data": "cipher", "index": 0})] };
        session.record(Record::Msg { m: Message { role: Role::Assistant, blocks: vec![details.clone()] } }).unwrap();
        let path = session.path().unwrap();
        drop(session);

        let legacy = json!({"t": "msg", "m": {"role": "assistant", "blocks": [{"type": "text", "text": "legacy"}]}});
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(format!("{legacy}\n").as_bytes()).unwrap();

        let replayed = Session::open(&path).unwrap();
        assert_eq!(replayed.messages[0].blocks[0], details);
        assert_eq!(replayed.messages[1].text(), "legacy");
    }

    #[test]
    fn delegated_usage_replays_separately_and_total_usage_sums() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::create(dir.path(), Path::new("/w")).unwrap();
        let own = Usage { input: 10, output: 3, cache_read: 2, cache_write: 1, reasoning: 1 };
        let delegated = Usage { input: 20, output: 6, cache_read: 4, cache_write: 2, reasoning: 2 };
        session.record(Record::Usage { u: own }).unwrap();
        session.record(Record::Delegated { u: delegated }).unwrap();
        let replayed = Session::open(&session.path().unwrap()).unwrap();
        assert_eq!(replayed.usage, own);
        assert_eq!(replayed.delegated, delegated);
        let mut total = own;
        total.add(delegated);
        assert_eq!(replayed.total_usage(), total);
    }

    #[test]
    fn old_session_without_delegated_usage_loads() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::create(dir.path(), Path::new("/w")).unwrap();
        let own = Usage { input: 7, output: 2, ..Usage::default() };
        session.record(Record::Usage { u: own }).unwrap();
        let path = session.path().unwrap();
        drop(session);
        let replayed = Session::open(&path).unwrap();
        assert_eq!(replayed.usage, own);
        assert_eq!(replayed.delegated, Usage::default());
    }

    #[test]
    fn forks_keep_both_branches() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::create(dir.path(), Path::new("/w")).unwrap();
        s.record(Record::Msg { m: Message::user_text("one") }).unwrap();
        s.checkpoint(Digest::of(b"x"), "two".into(), true).unwrap();
        s.record(Record::Msg { m: Message::user_text("two") }).unwrap();
        let mut f = s.fork(Path::new("/w"), 1).unwrap();
        f.record(Record::Name { name: "retry".into() }).unwrap();
        assert_ne!(f.id, s.id, "a fork in the same second still gets its own log");
        let sub = s.branch(dir.path()).unwrap();
        assert_eq!(Session::open(&dir.path().join(format!("{}.jsonl", sub.id))).unwrap().parent.as_deref(), Some(s.id.as_str()));
        assert_eq!(s.parent, None);
        std::fs::remove_file(dir.path().join(format!("{}.jsonl", sub.id))).unwrap();
        assert_eq!(list(dir.path()).len(), 2);
        let f = Session::open(&dir.path().join(format!("{}.jsonl", f.id))).unwrap();
        assert_eq!((f.messages.len(), f.checkpoints.len(), f.title().as_str()), (1, 1, "retry"));
        assert_eq!(Session::open(&dir.path().join(format!("{}.jsonl", s.id))).unwrap().messages.len(), 2);
    }

    #[test]
    fn action_timeline_replays_and_forks_without_future_actions() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::create(dir.path(), dir.path()).unwrap();
        for (at_msg, kind) in [(1, ActionKind::View), (2, ActionKind::Run)] {
            session.record(Record::Msg { m: Message::user_text("fixture") }).unwrap();
            session
                .record(Record::Action {
                    action: Action {
                        kind,
                        at_msg,
                        name: "fixture".into(),
                        time_ms: 100,
                        duration_ms: 25,
                        result: "Succeeded".into(),
                        pictures: if at_msg == 1 { vec!["iVBORw0KGgo=".into()] } else { vec![] },
                    },
                })
                .unwrap();
        }
        let replay = Session::read(&session.path().unwrap()).unwrap();
        assert_eq!(replay.actions[0].duration_ms, 25);
        assert_eq!(replay.actions[0].result, "Succeeded");
        assert_eq!(replay.actions[0].pictures, ["iVBORw0KGgo="]);
        assert_eq!(replay.actions[1].kind, ActionKind::Run);
        let fork = replay.fork(dir.path(), 1).unwrap();
        assert_eq!(fork.actions.len(), 1);
        assert_eq!(fork.actions[0].kind, ActionKind::View);
    }

    #[test]
    fn a_torn_line_loses_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::create(dir.path(), dir.path()).unwrap();
        s.record(Record::Msg { m: Message::user_text("one") }).unwrap();
        let path = list(dir.path()).remove(0);
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(br#"{"t":"msg","m":{"role":"#).unwrap();
        let mut s = Session::open(&path).unwrap();
        s.record(Record::Msg { m: Message::user_text("two") }).unwrap();
        let texts: Vec<String> = Session::open(&path).unwrap().messages.iter().map(Message::text).collect();
        assert_eq!(texts, ["one", "two"]);
    }

    #[test]
    fn a_marker_left_by_a_dead_process_reports_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::create(dir.path(), dir.path()).unwrap();
        s.mark_live();
        let log = s.path().unwrap();
        assert!(interrupted(dir.path()).is_empty(), "this process is alive");
        let dead = Marker { pid: 999_999, since: 1, boot: boot_id(), started: now() };
        std::fs::write(log.with_extension("live"), serde_json::to_vec(&dead).unwrap()).unwrap();
        assert_eq!(interrupted(dir.path()), std::slice::from_ref(&log));
        let rebooted = Marker { pid: std::process::id(), since: 0, boot: "another boot".into(), started: now() };
        std::fs::write(log.with_extension("live"), serde_json::to_vec(&rebooted).unwrap()).unwrap();
        assert_eq!(interrupted(dir.path()), std::slice::from_ref(&log));
        settle(&log);
        assert!(interrupted(dir.path()).is_empty());
        s.mark_live();
        drop(s);
        assert!(!log.with_extension("live").exists(), "a clean close removes the marker");
    }

    #[test]
    fn latest_closed_skips_live_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let older = Session::create(dir.path(), Path::new("/w")).unwrap();
        let older_log = older.path().unwrap();
        drop(older);
        let mut live = Session::create(dir.path(), Path::new("/w")).unwrap();
        live.mark_live();
        assert_eq!(latest_closed(dir.path()), Some(older_log));
        drop(live);
        assert!(latest_closed(dir.path()).is_some(), "after a clean close the newest session can resume");
    }

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(0), "1970-01-01 00:00:00");
        assert_eq!(timestamp(1_795_000_000), "2026-11-18 11:06:40");
    }
}
