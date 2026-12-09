//! Bounded unified diffs of snapshot changes, shared by self-review, races and teams.

use crate::snapshot::{self, ChangeKind, Digest, Entry, Kind, Store};

fn mode(entry: &Entry) -> u32 {
    entry.permissions()
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Exec => "executable",
        Kind::Link => "symlink",
    }
}

/// The changes since snapshot `start` as a unified diff of at most `limit` characters, plus how
/// many files and added/removed lines they touch. Changes a patch cannot show (binary content,
/// permissions, symlinks and empty files) are called out explicitly instead of disappearing.
pub(crate) fn since(store: &Store, start: Digest, limit: usize) -> Option<(String, usize, usize)> {
    let (_, now) = store.snapshot().ok()?;
    let before = store.manifest(start).ok()?;
    let changes = snapshot::changes(&before, &now);
    if changes.is_empty() {
        return None;
    }
    let read = |m: &snapshot::Manifest, p: &str| m.get(p).and_then(|e| store.get(e.hash).ok()).unwrap_or_default();
    let shown = changes.len().min(40);
    let hidden = changes.len() - shown;
    let mut omitted = String::new();
    if hidden > 0 {
        let names = changes[shown..].iter().take(20).map(|c| c.path.as_str()).collect::<Vec<_>>().join(", ");
        let more = if hidden > 20 { ", …" } else { "" };
        omitted = format!("\n# {hidden} more changed files not shown: {names}{more}\n");
    }
    let patch_limit = limit.saturating_sub(omitted.len() + 80);
    let (mut out, mut lines) = (String::new(), 0);
    for c in changes.iter().take(shown) {
        let (old, new) = (before.get(&c.path), now.get(&c.path));
        let (a, b) = (read(&before, &c.path), read(&now, &c.path));
        let binary = crate::tools::is_binary(&a) || crate::tools::is_binary(&b);
        let linked = old.is_some_and(|e| e.kind == Kind::Link) || new.is_some_and(|e| e.kind == Kind::Link);
        match c.kind {
            ChangeKind::Added => {
                if let Some(e) = new {
                    if e.kind == Kind::Link {
                        out.push_str(&format!("# symlink added: {} -> {}\n", c.path, String::from_utf8_lossy(&b)));
                    } else if binary {
                        out.push_str(&format!("# binary file added: {} ({} bytes)\n", c.path, b.len()));
                    } else if b.is_empty() {
                        out.push_str(&format!("# empty file added: {}\n", c.path));
                    } else if e.kind == Kind::Exec {
                        out.push_str(&format!("# executable file added: {} (mode {:03o})\n", c.path, mode(e)));
                    }
                }
            }
            ChangeKind::Deleted => {
                if let Some(e) = old {
                    if e.kind == Kind::Link {
                        out.push_str(&format!("# symlink deleted: {} -> {}\n", c.path, String::from_utf8_lossy(&a)));
                    } else if binary {
                        out.push_str(&format!("# binary file deleted: {} ({} bytes)\n", c.path, a.len()));
                    } else if a.is_empty() {
                        out.push_str(&format!("# empty file deleted: {}\n", c.path));
                    } else if e.kind == Kind::Exec {
                        out.push_str(&format!("# executable file deleted: {} (mode {:03o})\n", c.path, mode(e)));
                    }
                }
            }
            ChangeKind::Modified => {
                if let (Some(x), Some(y)) = (old, new) {
                    if x.kind != y.kind {
                        out.push_str(&format!("# kind changed: {} {} -> {}\n", c.path, kind(x.kind), kind(y.kind)));
                    }
                    if mode(x) != mode(y) {
                        out.push_str(&format!("# mode changed: {} {:03o} -> {:03o}\n", c.path, mode(x), mode(y)));
                    }
                    if binary {
                        out.push_str(&format!("# binary file modified: {} ({} -> {} bytes)\n", c.path, a.len(), b.len()));
                    }
                }
            }
        }
        if binary || linked {
            continue;
        }
        let (a, b) = (String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
        let (added, removed) = crate::tools::line_delta(&a, &b);
        lines += added + removed;
        if out.len() < patch_limit {
            let d = similar::TextDiff::from_lines(a.as_ref(), b.as_ref());
            out.push_str(&d.unified_diff().context_radius(3).header(&format!("a/{}", c.path), &format!("b/{}", c.path)).to_string());
        }
    }
    if out.len() > patch_limit {
        let cut = (0..=patch_limit).rev().find(|&i| out.is_char_boundary(i)).unwrap_or(0);
        out.truncate(cut);
        out.push_str("\n… diff cut; read the files for the rest\n");
    }
    out.push_str(&omitted);
    Some((out, changes.len(), lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn metadata_changes_are_visible() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("script.sh"), "echo ok\n").unwrap();
        let store = Store::open(dir.path(), data.path()).unwrap();
        let (start, _) = store.snapshot().unwrap();
        std::fs::write(dir.path().join("bin.dat"), [0, 159, 255]).unwrap();
        std::fs::write(dir.path().join("empty.txt"), []).unwrap();
        let mut mode = std::fs::metadata(dir.path().join("script.sh")).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(dir.path().join("script.sh"), mode).unwrap();
        let (diff, files, _) = since(&store, start, 20_000).unwrap();
        assert_eq!(files, 3);
        assert!(diff.contains("# binary file added: bin.dat"), "{diff}");
        assert!(diff.contains("# empty file added: empty.txt"), "{diff}");
        assert!(diff.contains("# mode changed: script.sh 644 -> 755"), "{diff}");
    }

    #[test]
    fn files_after_the_patch_cap_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path(), data.path()).unwrap();
        let (start, _) = store.snapshot().unwrap();
        for n in 1..=41 {
            std::fs::write(dir.path().join(format!("f{n:02}.txt")), "x\n").unwrap();
        }
        let (diff, files, _) = since(&store, start, 20_000).unwrap();
        assert_eq!(files, 41);
        assert!(diff.contains("# 1 more changed files not shown: f41.txt"), "{diff}");
    }
}
