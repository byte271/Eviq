//! Watch mode: write a comment ending in `eviq!` in any editor and save, and Eviq makes the change;
//! end it in `eviq?` and Eviq answers. A comment starting with `eviq` adds context to the next one.
//! Only comments written while Eviq watches count: what a file held when Eviq first saw it, what is
//! committed, and what Eviq wrote itself never set it off.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `eviq!`: make a change.
    Do,
    /// `eviq?`: answer a question.
    Ask,
    /// `eviq …`: context for the others.
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub path: String,
    /// 1-based.
    pub line: usize,
    /// The whole line, trimmed.
    pub text: String,
    pub kind: Kind,
}

/// Files bigger than this are never read for comments.
const MAX_FILE: u64 = 1 << 20;
/// A workspace with more files than this is not watched.
const MAX_FILES: usize = 50_000;
/// A scan that sees more changed files than this saw a checkout, a pull or a formatter, not a save.
const BULK: usize = 20;

/// The marker in one line of a file, if it holds one. Markdown files only count HTML comments, so
/// code samples in documentation never count.
fn kind(line: &str, markdown: bool) -> Option<Kind> {
    if !line.as_bytes().windows(4).any(|w| w.eq_ignore_ascii_case(b"eviq")) {
        return None;
    }
    const OPENERS: [&str; 8] = ["<!--", "/*", "//", "--", "#", ";", "%", "*"];
    let start = line.len() - line.trim_start().len();
    for (i, _) in line.char_indices() {
        let rest = &line[i..];
        let Some(op) = OPENERS.iter().find(|o| rest.starts_with(**o)) else { continue };
        let before = &line[..i];
        let at_start = i == start;
        if (markdown && *op != "<!--") || (*op == "*" && !at_start) || !(at_start || before.ends_with(char::is_whitespace)) {
            continue;
        }
        // Inside a string literal, it is not a comment.
        if before.matches('"').count() % 2 == 1 || before.matches('`').count() % 2 == 1 {
            continue;
        }
        let body = rest[op.len()..].trim_start_matches(|c: char| op.contains(c) || c == '!').trim();
        let body = body.trim_end_matches("-->").trim_end_matches("*/").trim().to_ascii_lowercase();
        let word_at = |at: usize| at == 0 || !body[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        let n = body.len();
        if body.ends_with("eviq!") && word_at(n - 5) || body.starts_with("eviq!") {
            return Some(Kind::Do);
        } else if body.ends_with("eviq?") && word_at(n - 5) || body.starts_with("eviq?") {
            return Some(Kind::Ask);
        } else if body.starts_with("eviq") && !body[4..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            return Some(Kind::Note);
        }
    }
    None
}

fn markdown(path: &str) -> bool {
    matches!(path.rsplit('.').next().map(str::to_ascii_lowercase).as_deref(), Some("md" | "mdx" | "markdown"))
}

/// The markers in a file's text.
fn markers(path: &str, text: &str) -> Vec<Marker> {
    let md = markdown(path);
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| kind(l, md).map(|kind| Marker { path: path.into(), line: i + 1, text: l.trim().into(), kind }))
        .collect()
}

fn read(path: &Path) -> Option<String> {
    let file = crate::tools::open_read_path(path).ok()?;
    let bytes = crate::tools::read_open_file(&file, MAX_FILE).ok()?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn require_trust(root: &Path) -> Result<(), String> {
    if crate::trust::is_trusted(root) {
        Ok(())
    } else {
        Err("watch mode requires a trusted workspace; run `eviq trust add` in this workspace first".into())
    }
}

/// What the scans know: each file's size and time, and the marker lines in it.
pub struct Watcher {
    root: PathBuf,
    stats: HashMap<String, (u64, Option<SystemTime>)>,
    marks: HashMap<String, Vec<String>>,
    primed: bool,
}

impl Watcher {
    pub fn new(root: PathBuf) -> Self {
        let root = crate::snapshot::canonical_root(&root);
        Self { root, stats: HashMap::new(), marks: HashMap::new(), primed: false }
    }

    /// Forget what changed so far: the next scan learns the files as they are.
    pub fn reprime(&mut self) {
        self.primed = false;
    }

    /// Markers that appeared in files changed since the last scan. The first scan only learns
    /// what is there.
    pub fn scan(&mut self) -> Result<Vec<Marker>, String> {
        let paths = crate::snapshot::walk(&self.root, &self.root).map_err(|e| format!("{e:#}"))?;
        if paths.len() > MAX_FILES {
            return Err(format!("this folder has over {MAX_FILES} files"));
        }
        let present: HashSet<&str> = paths.iter().map(String::as_str).collect();
        self.stats.retain(|p, _| present.contains(p.as_str()));
        self.marks.retain(|p, _| present.contains(p.as_str()));
        let mut changed = 0;
        let mut fresh = Vec::new();
        for p in &paths {
            let Ok(meta) = std::fs::symlink_metadata(self.root.join(p)) else { continue };
            let stat = (meta.len(), meta.modified().ok());
            if !meta.is_file() || self.stats.get(p) == Some(&stat) {
                continue;
            }
            self.stats.insert(p.clone(), stat);
            changed += 1;
            let found =
                if meta.len() <= MAX_FILE { read(&self.root.join(p)).map(|t| markers(p, &t)).unwrap_or_default() } else { Vec::new() };
            // New markers: those beyond the ones the file already had, counted by text.
            let mut known = self.marks.remove(p).unwrap_or_default();
            for m in &found {
                match known.iter().position(|t| *t == m.text) {
                    Some(i) => {
                        known.swap_remove(i);
                    }
                    None => fresh.push(m.clone()),
                }
            }
            if !found.is_empty() {
                self.marks.insert(p.clone(), found.into_iter().map(|m| m.text).collect());
            }
        }
        let learning = !self.primed || changed > BULK;
        self.primed = true;
        Ok(if learning { Vec::new() } else { fresh })
    }
}

pub enum Report {
    Found(Vec<Marker>),
    /// Watching stopped, and why.
    Stopped(String),
}

/// A watcher scanning in the background, about once a second.
pub struct Watch {
    watcher: Arc<Mutex<Watcher>>,
    reports: tokio::sync::mpsc::UnboundedReceiver<Report>,
    on: Arc<AtomicBool>,
    /// Held while this Eviq watches the folder, so two never act on the same comment.
    _lock: Option<std::fs::File>,
}

impl Watch {
    /// Starts watching `root`, unless it is the home folder or another Eviq already watches it.
    /// `locks` is where the per-folder lock files live.
    pub fn start(root: PathBuf, locks: Option<&Path>) -> Result<Self, String> {
        let root = crate::snapshot::canonical_root(&root);
        if root.parent().is_none() || dirs::home_dir().is_some_and(|h| h == root) {
            return Err("Eviq does not watch your home folder itself; start it in a project".into());
        }
        let lock = match locks {
            Some(dir) => {
                let _ = std::fs::create_dir_all(dir);
                let name = format!("{}.lock", &blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex()[..16]);
                let file = std::fs::File::create(dir.join(name)).map_err(|e| format!("cannot take the watch lock: {e}"))?;
                if file.try_lock().is_err() {
                    return Err("another Eviq already watches this folder".into());
                }
                Some(file)
            }
            None => None,
        };
        let watcher = Arc::new(Mutex::new(Watcher::new(root)));
        let on = Arc::new(AtomicBool::new(true));
        let (tx, reports) = tokio::sync::mpsc::unbounded_channel();
        let (weak, running) = (Arc::downgrade(&watcher), on.clone());
        std::thread::Builder::new()
            .name("eviq-watch".into())
            .spawn(move || {
                while let Some(w) = weak.upgrade() {
                    let started = Instant::now();
                    // The switch is read and reports are sent with the lock held, so `set` and
                    // `settle` always see every scan that finished and none that is under way.
                    let mut guard = w.lock().unwrap_or_else(|e| e.into_inner());
                    let sent = if !running.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        match guard.scan() {
                            Ok(found) if found.is_empty() => Ok(()),
                            Ok(found) => tx.send(Report::Found(found)),
                            Err(why) => {
                                running.store(false, Ordering::SeqCst);
                                tx.send(Report::Stopped(why))
                            }
                        }
                    };
                    drop(guard);
                    drop(w);
                    if sent.is_err() {
                        break;
                    }
                    std::thread::sleep((started.elapsed() * 20).clamp(Duration::from_secs(1), Duration::from_secs(15)));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { watcher, reports, on, _lock: lock })
    }

    pub fn on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Pauses or resumes; comments written while paused never count.
    pub fn set(&mut self, on: bool) {
        let mut w = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if on && !self.on() {
            w.reprime();
        }
        if !on {
            while self.reports.try_recv().is_ok() {}
        }
        self.on.store(on, Ordering::SeqCst);
    }

    /// The next report from the background scans.
    pub async fn next(&mut self) -> Option<Report> {
        self.reports.recv().await
    }

    /// Everything found since the last report taken, scanning once more now: call it right after
    /// Eviq did something, to sort out what appeared meanwhile.
    pub fn settle(&mut self) -> Vec<Marker> {
        let mut w = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        while let Ok(r) = self.reports.try_recv() {
            match r {
                Report::Found(found) => out.extend(found),
                Report::Stopped(_) => {}
            }
        }
        if self.on()
            && let Ok(found) = w.scan()
        {
            out.extend(found);
        }
        out
    }
}

/// Drops markers that are committed: someone else's, arriving with a pull or a checkout.
pub fn uncommitted(root: &Path, markers: Vec<Marker>) -> Vec<Marker> {
    let mut head: HashMap<String, Option<String>> = HashMap::new();
    markers
        .into_iter()
        .filter(|m| {
            let committed = head.entry(m.path.clone()).or_insert_with(|| {
                let out = std::process::Command::new("git")
                    .args(["show", &format!("HEAD:{}", m.path)])
                    .current_dir(root)
                    .stderr(std::process::Stdio::null())
                    .output()
                    .ok()?;
                out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
            });
            !committed.as_deref().is_some_and(|t| t.lines().any(|l| l.trim() == m.text))
        })
        .collect()
}

/// What the transcript shows for a batch of markers.
pub fn summary(markers: &[Marker]) -> String {
    let shown: Vec<String> =
        markers.iter().filter(|m| m.kind != Kind::Note).map(|m| format!("{}:{}  {}", m.path, m.line, m.text)).collect();
    format!("From your code:\n{}", shown.join("\n"))
}

/// The message for the model: the markers, each with the code around it as the file is now.
/// Markers no longer in their file are left out; `None` when none is left.
pub fn prompt(root: &Path, markers: &[Marker]) -> Option<String> {
    let root = crate::snapshot::canonical_root(root);
    let root = root.as_path();
    let mut by_file: BTreeMap<&str, Vec<&Marker>> = BTreeMap::new();
    for m in markers {
        by_file.entry(m.path.as_str()).or_default().push(m);
    }
    let mut listed = Vec::new();
    let mut kinds = Vec::new();
    let mut code = String::new();
    for (path, ms) in by_file {
        let Some(text) = read(&root.join(path)) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        // Line numbers as the file is now; a marker that moved is found again by its text.
        let mut at: Vec<(usize, &Marker)> = Vec::new();
        for m in ms {
            let near = |i: &usize| lines[*i].trim() == m.text;
            let found = (m.line.saturating_sub(1)..lines.len()).find(near).or_else(|| (0..lines.len()).find(near));
            if let Some(i) = found {
                at.push((i, m));
            }
        }
        if at.is_empty() {
            continue;
        }
        at.sort_by_key(|(i, _)| *i);
        let mut shown: Vec<(usize, usize)> = Vec::new();
        for (i, m) in &at {
            listed.push(format!("{path}:{}  {}", i + 1, m.text));
            kinds.push(m.kind);
            let (from, to) = (i.saturating_sub(6), (*i + 4).min(lines.len() - 1));
            match shown.last_mut() {
                Some(last) if from <= last.1 + 1 => last.1 = last.1.max(to),
                _ => shown.push((from, to)),
            }
        }
        code.push_str(&format!("\n{path}\n"));
        for (k, (from, to)) in shown.iter().enumerate() {
            if k > 0 {
                code.push_str("   ⋮\n");
            }
            for (i, l) in lines.iter().enumerate().take(to + 1).skip(*from) {
                let mark = if at.iter().any(|(j, _)| *j == i) { "→" } else { " " };
                code.push_str(&format!("{mark}{:>5} | {l}\n", i + 1));
            }
        }
    }
    let does = kinds.contains(&Kind::Do);
    let asks = kinds.contains(&Kind::Ask);
    if !does && !asks {
        return None;
    }
    let task = match (does, asks) {
        (true, true) => {
            "Do what the `eviq!` comments ask, reading more code as you need, then delete those comments and the `eviq` \
             context comments, nothing else. Answer the `eviq?` questions in your reply and leave them in place."
        }
        (true, false) => {
            "Do what the `eviq!` comments ask, reading more code as you need, then delete those comments and the `eviq` \
             context comments, nothing else."
        }
        _ => "Answer the `eviq?` questions in your reply, reading more code as you need. Change no files.",
    };
    Some(format!(
        "[Eviq] The user wrote instructions for you as comments in their code and saved: `eviq!` asks for a \
         change, `eviq?` asks a question, and a comment starting with `eviq` adds context. {task}\n\n{}\n{code}",
        listed.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn watch_does_not_read_markers_through_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let source = root.join("fixture.rs");
        let alias = root.join("alias.rs");
        std::fs::write(&source, "// explain this eviq?\n").unwrap();
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        assert!(read(&source).is_some());
        assert!(read(&alias).is_none());
    }

    #[test]
    fn markers_are_comments_that_end_or_start_with_eviq() {
        let k = |l: &str| kind(l, false);
        assert_eq!(k("    // handle the empty case eviq!"), Some(Kind::Do));
        assert_eq!(k("x = 1  # why two? eviq?"), Some(Kind::Ask));
        assert_eq!(k("-- EVIQ! add an index"), Some(Kind::Do));
        assert_eq!(k(" * eviq: the parser below too"), Some(Kind::Note));
        assert_eq!(k("/* make it async eviq! */"), Some(Kind::Do));
        assert_eq!(k("<!-- shorten this eviq! -->"), Some(Kind::Do));
        assert_eq!(k("; eviq? what calls this"), Some(Kind::Ask));
        assert_eq!(k("#include <x.h> // eviq! why this header"), Some(Kind::Do));
        for no in [
            r#"assert!(k("// handle it eviq!"));"#,
            "let s = `# do it eviq!`;",
            "see http://example.com/#eviq!",
            "// neviq!",
            "// eviqs are fine",
            "a * eviq! b",
            "// nothing here",
        ] {
            assert_eq!(k(no), None, "{no}");
        }
        assert_eq!(kind("// in a code sample eviq!", true), None, "Markdown counts only HTML comments");
        assert_eq!(kind("<!-- reword this eviq! -->", true), Some(Kind::Do));
    }

    #[test]
    fn only_new_markers_count_and_bulk_changes_are_learned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("old.rs"), "// already here eviq!\nfn a() {}\n").unwrap();
        let mut w = Watcher::new(root.clone());
        assert!(w.scan().unwrap().is_empty(), "the first scan only learns");
        let touch = |name: &str, text: &str| {
            std::fs::write(root.join(name), text).unwrap();
            let f = std::fs::File::options().write(true).open(root.join(name)).unwrap();
            f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        };
        touch("old.rs", "// already here eviq!\nfn a() {}\n// and this eviq!\n");
        let found = w.scan().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].text.as_str(), found[0].kind), (3, "// and this eviq!", Kind::Do));
        touch("old.rs", "fn a() {}\n");
        assert!(w.scan().unwrap().is_empty(), "removing markers finds nothing");
        touch("old.rs", "fn a() {}\n// and this eviq!\n");
        assert_eq!(w.scan().unwrap().len(), 1, "the same comment written again counts again");
        for i in 0..=BULK {
            std::fs::write(root.join(format!("gen{i}.rs")), "// generated eviq!\n").unwrap();
        }
        assert!(w.scan().unwrap().is_empty(), "a checkout is not a save");
    }

    #[test]
    fn the_prompt_shows_each_marker_in_its_code() {
        let dir = tempfile::tempdir().unwrap();
        let text: String =
            (1..=30).map(|i| if i == 20 { "    // return early when empty eviq!\n".into() } else { format!("line {i}\n") }).collect();
        std::fs::write(dir.path().join("a.rs"), &text).unwrap();
        let m = |line, text: &str, kind| Marker { path: "a.rs".into(), line, text: text.into(), kind };
        let found = vec![m(18, "// return early when empty eviq!", Kind::Do), m(3, "// eviq gone", Kind::Note)];
        let p = prompt(dir.path(), &found).unwrap();
        assert!(p.contains("a.rs:20  // return early when empty eviq!"), "{p}");
        assert!(p.contains("→   20 |     // return early when empty eviq!") && p.contains("   14 | line 14") && !p.contains("| line 13"));
        assert!(!p.contains("eviq gone") && p.contains("delete those comments"));
        assert!(prompt(dir.path(), &[m(3, "// eviq gone", Kind::Note)]).is_none());
        assert_eq!(summary(&found), "From your code:\na.rs:18  // return early when empty eviq!");
    }

    #[tokio::test]
    async fn one_eviq_watches_a_folder_and_settle_finds_what_appeared() {
        let dir = tempfile::tempdir().unwrap();
        let locks = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        std::fs::create_dir(&root).unwrap();
        let mut w = Watch::start(root.clone(), Some(locks.path())).unwrap();
        assert!(Watch::start(root.clone(), Some(locks.path())).is_err());
        w.settle();
        std::fs::write(root.join("b.py"), "x = 1\n# make x a constant eviq!\n").unwrap();
        let found = w.settle();
        assert_eq!(found.len(), 1);
        assert!(w.settle().is_empty(), "each marker is reported once");
        w.set(false);
        std::fs::write(root.join("c.py"), "# while paused eviq!\n").unwrap();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        w.set(true);
        assert!(w.settle().is_empty(), "comments written while paused never count");
    }
}
