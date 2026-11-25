//! Append-only session log. Replaying it reproduces the exact state, including fold epochs, so a
//! resumed session compiles byte-identical requests and keeps the provider cache warm.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::model::{Message, Usage};
use crate::store::Digest;
use crate::tools::Step;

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
    /// Conversation brought in from another app; `hash` is the BLAKE3 of the source log.
    Import {
        app: String,
        source: PathBuf,
        hash: String,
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
    pub imported: Option<String>,
    pub fold: usize,
    pub drop: usize,
    pub usage: Usage,
    /// Directory of the log, for starting sibling sessions.
    pub dir: Option<PathBuf>,
    file: Option<File>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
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
    /// An unpersisted session (subagents, tests).
    pub fn ephemeral() -> Self {
        Self { created: now(), ..Self::default() }
    }

    pub fn create(dir: &Path, root: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let created = now();
        let id = format!("{}-{:04x}", timestamp(created).replace(['-', ':'], "").replace(' ', "-"), std::process::id() & 0xffff);
        let file = OpenOptions::new().create_new(true).append(true).open(dir.join(format!("{id}.jsonl")))?;
        let mut s = Self { id, created, dir: Some(dir.to_path_buf()), file: Some(file), ..Self::default() };
        s.record(Record::Meta { root: root.to_path_buf(), created })?;
        Ok(s)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let reader = BufReader::new(File::open(path).with_context(|| format!("opening {}", path.display()))?);
        let mut s = Self::default();
        for (i, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Record>(&line) {
                Ok(r) => s.apply(r),
                // A crash can leave a torn final line; everything before it is intact.
                Err(e) => eprintln!("eviq: skipping unreadable session line {}: {e}", i + 1),
            }
        }
        s.id = path.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_string();
        s.dir = path.parent().map(Path::to_path_buf);
        s.file = Some(OpenOptions::new().append(true).open(path)?);
        Ok(s)
    }

    pub fn record(&mut self, r: Record) -> Result<()> {
        if let Some(f) = &mut self.file {
            let mut line = serde_json::to_string(&r)?;
            line.push('\n');
            f.write_all(line.as_bytes()).context("writing session log")?;
        }
        self.apply(r);
        Ok(())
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
            Record::Fold { at } => self.fold = at,
            Record::Drop { at } => self.drop = at,
            Record::Truncate { len } => {
                self.messages.truncate(len);
                self.fold = self.fold.min(len);
                self.drop = self.drop.min(len);
            }
            Record::Usage { u } => self.usage.add(u),
            Record::Import { hash, .. } => self.imported = Some(hash),
        }
    }

    pub fn checkpoint(&mut self, snap: Digest, label: String, prompt: bool) -> Result<usize> {
        let n = self.checkpoints.last().map_or(1, |c| c.n + 1);
        let c = Checkpoint { n, snap, at_msg: self.messages.len(), label, prompt, time: now() };
        self.record(Record::Checkpoint { c })?;
        Ok(n)
    }

    /// First prompt text, for session listings.
    pub fn title(&self) -> String {
        self.messages.iter().find(|m| m.is_prompt()).map(|m| m.text()).unwrap_or_default()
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn timestamps() {
        assert_eq!(timestamp(0), "1970-01-01 00:00:00");
        assert_eq!(timestamp(1_795_000_000), "2026-11-18 11:06:40");
    }
}
