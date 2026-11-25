//! What Eviq knows about the user: habits, likes, dislikes and facts the user stated, kept in one
//! local Markdown file (`~/.config/eviq/memory.md`) that the user can read, edit or delete. It is
//! only ever read into the system prompt; nothing here is sent anywhere else.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub const KINDS: [&str; 4] = ["habit", "like", "dislike", "fact"];

pub struct Memory {
    path: PathBuf,
}

impl Memory {
    pub fn new(config_dir: &Path) -> Self {
        Self { path: config_dir.join("memory.md") }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Entries as `(kind, note)`, in the order they were added.
    pub fn entries(&self) -> Vec<(String, String)> {
        let text = fs::read_to_string(&self.path).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let (kind, note) = l.strip_prefix("- [")?.split_once("] ")?;
                Some((kind.to_string(), note.trim().to_string()))
            })
            .collect()
    }

    pub fn add(&self, kind: &str, note: &str) -> Result<bool> {
        if !KINDS.contains(&kind) {
            bail!("kind must be one of {}", KINDS.join(", "));
        }
        let note = crate::redact::redact(&note.split_whitespace().collect::<Vec<_>>().join(" "));
        if note.is_empty() {
            bail!("the note is empty");
        }
        let mut all = self.entries();
        if all.iter().any(|(k, n)| k == kind && n.eq_ignore_ascii_case(&note)) {
            return Ok(false);
        }
        all.push((kind.to_string(), note));
        self.save(&all)?;
        Ok(true)
    }

    /// Removes entry `n` (1-based, as listed); returns it.
    pub fn remove(&self, n: usize) -> Result<(String, String)> {
        let mut all = self.entries();
        if n == 0 || n > all.len() {
            bail!("no entry {n}; there are {}", all.len());
        }
        let gone = all.remove(n - 1);
        self.save(&all)?;
        Ok(gone)
    }

    pub fn clear(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Numbered list for people and for the system prompt.
    pub fn render(&self) -> String {
        self.entries().iter().enumerate().map(|(i, (k, n))| format!("{}. [{k}] {n}\n", i + 1)).collect()
    }

    fn save(&self, all: &[(String, String)]) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let body: String = all.iter().map(|(k, n)| format!("- [{k}] {n}\n")).collect();
        let tmp = self.path.with_extension("md.tmp");
        crate::setup::write_private(&tmp, &format!("# Eviq memory (local only; edit or delete freely)\n\n{body}"))?;
        fs::rename(&tmp, &self.path).with_context(|| format!("writing {}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_dedupe_remove_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::new(dir.path());
        assert!(m.add("habit", "After each task,  run   the full test suite").unwrap());
        assert!(!m.add("habit", "after each task, run the full test suite").unwrap());
        assert!(m.add("dislike", "emoji in commit messages").unwrap());
        assert!(m.add("mood", "x").is_err());
        assert_eq!(m.render(), "1. [habit] After each task, run the full test suite\n2. [dislike] emoji in commit messages\n");
        assert_eq!(m.remove(1).unwrap().1, "After each task, run the full test suite");
        assert!(m.remove(5).is_err());
        assert_eq!(m.entries().len(), 1);
        m.clear().unwrap();
        m.clear().unwrap();
        assert!(m.entries().is_empty());
    }

    #[test]
    fn secrets_are_not_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::new(dir.path());
        m.add("fact", "my key is sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789").unwrap();
        assert!(!m.render().contains("abcdefghijklmnop"), "{}", m.render());
    }
}
