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

fn clean(kind: &str, note: &str) -> Result<(String, String)> {
    if !KINDS.contains(&kind) {
        bail!("kind must be one of {}", KINDS.join(", "));
    }
    let note = crate::redact::redact(&note.split_whitespace().collect::<Vec<_>>().join(" "));
    if note.is_empty() {
        bail!("the note is empty");
    }
    Ok((kind.to_string(), note))
}

/// Deterministically extract memory entries from an Eviq export or a Markdown memory file.
///
/// Eviq entries keep their explicit kind. Other Markdown files only contribute bullets from
/// `User preferences` sections, imported verbatim as facts; procedural memory and generated
/// summaries are not treated as user facts.
pub fn importable_entries(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut preferences = false;
    for line in text.lines() {
        if let Some((kind, note)) = line.strip_prefix("- [").and_then(|l| l.split_once("] "))
            && KINDS.contains(&kind)
        {
            out.push((kind.to_string(), note.trim().to_string()));
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim().to_ascii_lowercase();
            preferences = heading == "user preferences";
            continue;
        }
        if preferences && let Some(note) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let note = note.trim();
            if !note.is_empty() {
                out.push(("fact".to_string(), note.to_string()));
            }
        }
    }
    out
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
        self.read_entries().unwrap_or_default()
    }

    fn read_entries(&self) -> Result<Vec<(String, String)>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.path.display())),
        };
        Ok(text
            .lines()
            .filter_map(|l| {
                let (kind, note) = l.strip_prefix("- [")?.split_once("] ")?;
                Some((kind.to_string(), note.trim().to_string()))
            })
            .collect())
    }

    pub fn add(&self, kind: &str, note: &str) -> Result<bool> {
        let (kind, note) = clean(kind, note)?;
        let mut all = self.read_entries()?;
        if all.iter().any(|(k, n)| *k == kind && n.eq_ignore_ascii_case(&note)) {
            return Ok(false);
        }
        all.push((kind, note));
        self.save(&all)?;
        Ok(true)
    }

    /// Add imported entries in one write. Returns `(added, duplicates)`.
    pub fn extend(&self, entries: Vec<(String, String)>) -> Result<(usize, usize)> {
        let mut all = self.read_entries()?;
        let mut added = 0;
        let mut duplicates = 0;
        for (kind, note) in entries {
            let (kind, note) = clean(&kind, &note)?;
            if all.iter().any(|(k, n)| *k == kind && n.eq_ignore_ascii_case(&note)) {
                duplicates += 1;
                continue;
            }
            all.push((kind, note));
            added += 1;
        }
        if added > 0 {
            self.save(&all)?;
        }
        Ok((added, duplicates))
    }

    /// Removes entry `n` (1-based, as listed); returns it.
    pub fn remove(&self, n: usize) -> Result<(String, String)> {
        let mut all = self.read_entries()?;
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

    #[test]
    fn imports_eviq_entries_and_codex_user_preferences_verbatim() {
        let text = r#"# memory

- [habit] run tests after repairs

# Task Group: repo work
scope: x
applies_to: cwd=/repo; reuse_rule=x

## Task 1: fix

### keywords

- rust, tests

## User preferences

- when repairs finish, the user corrected: "run the tests" -> verify before claiming success [Task 1]
- keep UI stable [Task 1][Task 2]

## Reusable knowledge

- not a user preference

## User preference

- singular heading is not the Codex memory section
"#;
        assert_eq!(
            importable_entries(text),
            vec![
                ("habit".into(), "run tests after repairs".into()),
                (
                    "fact".into(),
                    "when repairs finish, the user corrected: \"run the tests\" -> verify before claiming success [Task 1]".into()
                ),
                ("fact".into(), "keep UI stable [Task 1][Task 2]".into()),
            ]
        );
    }

    #[test]
    fn unreadable_memory_is_not_replaced_by_import() {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::new(dir.path());
        std::fs::write(m.path(), [0xff, 0xfe, b'x']).unwrap();
        assert!(m.extend(vec![("fact".into(), "new".into())]).is_err());
        assert_eq!(std::fs::read(m.path()).unwrap(), [0xff, 0xfe, b'x']);
    }

    #[test]
    fn extend_imports_once_and_counts_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::new(dir.path());
        m.add("fact", "keep UI stable").unwrap();
        let (added, duplicates) = m
            .extend(vec![
                ("fact".into(), "keep UI stable".into()),
                ("fact".into(), "use small help output".into()),
                ("fact".into(), "use small help output".into()),
            ])
            .unwrap();
        assert_eq!((added, duplicates), (1, 2));
        assert_eq!(m.entries().len(), 2);
    }
}
