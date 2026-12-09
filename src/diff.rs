//! Bounded unified diffs of snapshot changes, shared by self-review, races and teams.

use crate::snapshot::{self, Digest, Store};

/// The changes since snapshot `start` as a unified diff of at most `limit` characters, plus how
/// many files and added/removed lines they touch.
pub(crate) fn since(store: &Store, start: Digest, limit: usize) -> Option<(String, usize, usize)> {
    let (_, now) = store.snapshot().ok()?;
    let before = store.manifest(start).ok()?;
    let changes = snapshot::changes(&before, &now);
    if changes.is_empty() {
        return None;
    }
    let read = |m: &snapshot::Manifest, p: &str| m.get(p).and_then(|e| store.get(e.hash).ok()).unwrap_or_default();
    let (mut out, mut lines) = (String::new(), 0);
    for c in changes.iter().take(40) {
        let (a, b) = (read(&before, &c.path), read(&now, &c.path));
        if crate::tools::is_binary(&a) || crate::tools::is_binary(&b) {
            continue;
        }
        let (a, b) = (String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
        let (added, removed) = crate::tools::line_delta(&a, &b);
        lines += added + removed;
        if out.len() < limit {
            let d = similar::TextDiff::from_lines(a.as_ref(), b.as_ref());
            out.push_str(&d.unified_diff().context_radius(3).header(&format!("a/{}", c.path), &format!("b/{}", c.path)).to_string());
        }
    }
    if out.len() > limit {
        let cut = (0..=limit).rev().find(|&i| out.is_char_boundary(i)).unwrap_or(0);
        out.truncate(cut);
        out.push_str("\n… diff cut; read the files for the rest\n");
    }
    Some((out, changes.len(), lines))
}
