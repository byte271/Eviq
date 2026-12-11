//! `apply_patch`: the patch format OpenAI's GPT models are trained to write. Offered to those models
//! in place of `edit`. Every hunk must match the current file, so a patch against a stale view
//! fails with the nearest current lines instead of landing in the wrong place; a patch applies
//! completely or not at all.
//!
//! ```text
//! *** Begin Patch
//! *** Update File: src/app.py
//! @@ def handler():
//! -    return 1
//! +    return 2
//! *** Add File: notes.txt
//! +hello
//! *** Delete File: old.txt
//! *** End Patch
//! ```

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, is_binary, line_delta, spec};
use crate::message::ToolSpec;
use crate::snapshot::{Digest, MAX_FILE};

pub struct ApplyPatch;

#[derive(Debug, PartialEq)]
enum Op {
    Add { path: String, lines: Vec<String> },
    Delete { path: String },
    Update { path: String, to: Option<String>, hunks: Vec<Hunk> },
}

#[derive(Debug, Default, PartialEq)]
struct Hunk {
    /// `@@` context lines that locate the hunk, outermost first.
    anchors: Vec<String>,
    /// Context and removed lines, in order: what the file must contain.
    old: Vec<String>,
    /// Context and added lines, in order: what replaces it.
    new: Vec<String>,
    /// The hunk ends at the end of the file.
    eof: bool,
}

/// The patch text of a call: `input`, or the aliases models use.
pub fn patch_text(input: &Value) -> &str {
    ["input", "patch", "diff"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).unwrap_or("")
}

/// Every path a patch touches, for policy checks before it runs.
pub fn patch_paths(text: &str) -> Vec<String> {
    checked_patch_paths(text).unwrap_or_default()
}

pub(super) fn checked_patch_paths(text: &str) -> Result<Vec<String>> {
    Ok(parse(text)?
        .into_iter()
        .flat_map(|op| match op {
            Op::Add { path, .. } | Op::Delete { path } => vec![path],
            Op::Update { path, to, .. } => std::iter::once(path).chain(to).collect(),
        })
        .collect())
}

/// Apply one update-file patch to an in-memory text. Used by oracle refinement, where the
/// candidate exists only in memory until the real project check proves it.
pub fn apply_update_text(path: &str, before: &str, patch: &str) -> Result<String> {
    let ops = parse(patch)?;
    if ops.len() != 1 {
        bail!("the refinement patch must update exactly one file");
    }
    match &ops[0] {
        Op::Update { path: p, to: None, hunks } if p.trim_start_matches("./") == path.trim_start_matches("./") => {
            let lines: Vec<&str> = before.lines().collect();
            let mut cursor = 0;
            for h in hunks {
                if h.old.len() > lines.len()
                    || !(cursor..=lines.len().saturating_sub(h.old.len()))
                        .any(|at| h.old.iter().enumerate().all(|(k, w)| lines.get(at + k).copied() == Some(w.as_str())))
                {
                    bail!("oracle refinement patch context must match exactly");
                }
                cursor += h.old.len();
            }
            apply_hunks(path, before, hunks)
        }
        Op::Update { .. } => bail!("the refinement patch path does not match the candidate"),
        _ => bail!("the refinement patch must be an update, not an add or delete"),
    }
}

fn parse(text: &str) -> Result<Vec<Op>> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut i = lines.iter().position(|l| l.trim() == "*** Begin Patch").context("the patch must start with `*** Begin Patch`")? + 1;
    let mut ops = Vec::new();
    while i < lines.len() {
        let line = lines[i];
        if line.trim() == "*** End Patch" {
            return Ok(ops);
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            i += 1;
            let mut body = Vec::new();
            while i < lines.len() && !lines[i].starts_with("*** ") {
                body.push(lines[i].strip_prefix('+').unwrap_or(lines[i]).to_string());
                i += 1;
            }
            ops.push(Op::Add { path: path.trim().into(), lines: body });
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            ops.push(Op::Delete { path: path.trim().into() });
            i += 1;
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            i += 1;
            let mut to = None;
            if let Some(dest) = lines.get(i).and_then(|l| l.strip_prefix("*** Move to: ")) {
                to = Some(dest.trim().to_string());
                i += 1;
            }
            let mut hunks: Vec<Hunk> = Vec::new();
            let mut cur = Hunk::default();
            let mut started = false;
            while i < lines.len() {
                let l = lines[i];
                if l == "*** End of File" {
                    cur.eof = true;
                    i += 1;
                    continue;
                }
                if l.starts_with("*** ") {
                    break;
                }
                if let Some(anchor) = l.strip_prefix("@@") {
                    if started && (!cur.old.is_empty() || !cur.new.is_empty()) {
                        hunks.push(std::mem::take(&mut cur));
                    }
                    started = true;
                    let anchor = anchor.trim();
                    if !anchor.is_empty() {
                        cur.anchors.push(anchor.to_string());
                    }
                } else {
                    started = true;
                    match l.chars().next() {
                        Some('-') => cur.old.push(l[1..].to_string()),
                        Some('+') => cur.new.push(l[1..].to_string()),
                        Some(' ') => {
                            cur.old.push(l[1..].to_string());
                            cur.new.push(l[1..].to_string());
                        }
                        // Models often drop the space that marks an empty context line.
                        _ => {
                            cur.old.push(l.to_string());
                            cur.new.push(l.to_string());
                        }
                    }
                }
                i += 1;
            }
            if !cur.old.is_empty() || !cur.new.is_empty() {
                hunks.push(cur);
            }
            if hunks.is_empty() && to.is_none() {
                bail!("`*** Update File: {}` has no hunks", path.trim());
            }
            ops.push(Op::Update { path: path.trim().into(), to, hunks });
        } else if line.trim().is_empty() {
            i += 1;
        } else {
            bail!(
                "unexpected line {}: {line:?}; expected `*** Add File:`, `*** Update File:`, `*** Delete File:` or `*** End Patch`",
                i + 1
            );
        }
    }
    Ok(ops)
}

/// Where `want` occurs in `lines` at or after `from`: exact first, then ignoring trailing and then
/// surrounding whitespace, the way models misremember indentation.
fn find(lines: &[String], want: &[String], from: usize, eof: bool) -> Option<usize> {
    if want.is_empty() {
        return Some(if eof { lines.len() } else { from });
    }
    if want.len() > lines.len() {
        return None;
    }
    // Exact, then ignoring trailing whitespace, then ignoring surrounding whitespace.
    let normalize = [|l: &str| l.to_string(), |l: &str| l.trim_end().to_string(), |l: &str| l.trim().to_string()];
    let last = lines.len() - want.len();
    for norm in normalize {
        let fits = |at: usize| want.iter().enumerate().all(|(k, w)| norm(&lines[at + k]) == norm(w));
        if eof {
            if last >= from && fits(last) {
                return Some(last);
            }
            continue;
        }
        if let Some(at) = (from..=last).find(|&at| fits(at)) {
            return Some(at);
        }
    }
    None
}

fn apply_hunks(path: &str, text: &str, hunks: &[Hunk]) -> Result<String> {
    let crlf = text.contains("\r\n");
    let final_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(|l| l.trim_end_matches('\r').to_string()).collect();
    let mut cursor = 0;
    for (n, h) in hunks.iter().enumerate() {
        for a in &h.anchors {
            match lines.iter().skip(cursor).position(|l| l.trim() == a.trim()) {
                Some(k) => cursor += k + 1,
                None => bail!("hunk {} of {path}: no line `{a}` after line {cursor}; re-read the file", n + 1),
            }
        }
        let Some(at) = find(&lines, &h.old, cursor, h.eof) else {
            let near = h.old.iter().find(|l| !l.trim().is_empty()).and_then(|w| lines.iter().position(|l| l.trim() == w.trim()));
            let hint = near.map_or(String::new(), |i| {
                let lo = i.saturating_sub(3);
                let shown: Vec<String> =
                    lines[lo..(i + 4).min(lines.len())].iter().enumerate().map(|(k, l)| format!("{}: {l}", lo + k + 1)).collect();
                format!(" Current lines near the first one:\n{}", shown.join("\n"))
            });
            bail!("hunk {} of {path} does not match the file: its context and `-` lines are not there.{hint}", n + 1);
        };
        let end = at + h.old.len();
        lines.splice(at..end, h.new.iter().cloned());
        cursor = at + h.new.len();
    }
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = lines.join(eol);
    if final_newline && !out.is_empty() {
        out.push_str(eol);
    }
    Ok(out)
}

impl Tool for ApplyPatch {
    fn spec(&self) -> ToolSpec {
        spec(
            "apply_patch",
            "Edit files by applying a patch. Format: `*** Begin Patch`, then for each file `*** Add File: path` \
             (every line prefixed with `+`), `*** Delete File: path`, or `*** Update File: path` (optionally \
             `*** Move to: new/path`) followed by hunks. A hunk starts with `@@`, optionally followed by a line \
             that locates it such as a function signature, then lines prefixed with ` ` (context, about three \
             before and after), `-` (remove) or `+` (add). End with `*** End Patch`. Context must match the \
             current file; the whole patch applies or none of it does.",
            json!({
                "type": "object",
                "properties": {"input": {"type": "string", "description": "The whole patch, from *** Begin Patch to *** End Patch"}},
                "required": ["input"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Write
    }

    fn title(&self, input: &Value) -> String {
        format!("apply_patch {}", patch_paths(patch_text(input)).join(", "))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let _write_lock = cx.lock_live_workspace_write()?;
            let ops = parse(patch_text(&input))?;
            if ops.is_empty() {
                bail!("the patch changes nothing");
            }
            if let Some(targets) = cx.write_targets("apply_patch", &input) {
                targets?;
            }
            // Work out every result first, so a failing hunk leaves every file untouched.
            let mut writes: Vec<(PathBuf, String, Option<String>)> = Vec::new();
            let mut deletes: Vec<PathBuf> = Vec::new();
            let mut summary = Vec::new();
            for op in &ops {
                match op {
                    Op::Add { path, lines } => {
                        let abs = cx.writable(path)?;
                        if abs.exists() {
                            bail!("{path} already exists; update it instead of adding it");
                        }
                        let mut text = lines.join("\n");
                        text.push('\n');
                        summary.push(format!("A {path} (+{})", lines.len()));
                        writes.push((abs, text, None));
                    }
                    Op::Delete { path } => {
                        let abs = cx.writable(path)?;
                        if !abs.is_file() {
                            bail!("{path} does not exist");
                        }
                        summary.push(format!("D {path}"));
                        deletes.push(abs);
                    }
                    Op::Update { path, to, hunks } => {
                        let abs = cx.writable(path)?;
                        let bytes = super::fs::read_for_write(&abs)
                            .with_context(|| format!("cannot open {path} for patching; use `*** Add File:` to create it"))?;
                        if is_binary(&bytes) {
                            bail!("{path} is binary");
                        }
                        let before = String::from_utf8(bytes).with_context(|| format!("{path} is not valid UTF-8"))?;
                        let after = apply_hunks(path, &before, hunks)?;
                        if after.len() as u64 > MAX_FILE {
                            bail!("{path} would exceed the snapshot size limit");
                        }
                        let (add, del) = line_delta(&before, &after);
                        match to {
                            Some(dest) => {
                                let dest_abs = cx.writable(dest)?;
                                if dest_abs.exists() {
                                    bail!("cannot move {path} to {dest}: it exists");
                                }
                                summary.push(format!("R {path} -> {dest} (+{add} -{del})"));
                                writes.push((dest_abs, after, None));
                                deletes.push(abs);
                            }
                            None => {
                                summary.push(format!("M {path} (+{add} -{del})"));
                                writes.push((abs, after, Some(before)));
                            }
                        }
                    }
                }
            }
            for (abs, text, before) in &writes {
                cx.recheck_write(abs)?;
                if let Some(parent) = abs.parent() {
                    fs::create_dir_all(parent)?;
                }
                cx.recheck_write(abs)?;
                if before.is_some() {
                    let mode = fs::symlink_metadata(abs)?.permissions();
                    let mode = std::os::unix::fs::PermissionsExt::mode(&mode);
                    crate::snapshot::durable_write(abs, text.as_bytes(), Some(mode))?;
                } else {
                    crate::snapshot::durable_write_new(abs, text.as_bytes(), Some(0o644))?;
                }
                super::fs::invalidate_python_cache(abs);
                let mut st = cx.state.lock().unwrap();
                let was_seen = before.as_ref().is_some_and(|b| st.seen.get(abs) == Some(&Digest::of(b.as_bytes())));
                if before.is_none() || was_seen {
                    st.seen.insert(abs.clone(), Digest::of(text.as_bytes()));
                } else {
                    st.seen.remove(abs);
                }
            }
            for abs in &deletes {
                cx.recheck_write(abs)?;
                fs::remove_file(abs)?;
                super::fs::invalidate_python_cache(abs);
                cx.state.lock().unwrap().seen.remove(abs);
            }
            let mut out = String::from("Applied:\n");
            for s in &summary {
                let _ = writeln!(out, "{s}");
            }
            let mut broken = 0;
            for (abs, _, _) in &writes {
                if let Some(e) = super::syntax::check(abs).await {
                    out.push_str(&super::syntax::note(&cx.rel(abs), &e));
                    broken += 1;
                }
            }
            let flag = if broken > 0 { format!(" · {broken} do not parse") } else { String::new() };
            Ok(Outcome::ok(out, format!("apply_patch {}{flag}", summary.join(", "))))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_ctx;

    const PATCH: &str = "*** Begin Patch\n*** Update File: app.py\n@@ def handler():\n-    return 1\n+    return 2\n*** Add File: notes/a.txt\n+hello\n*** Delete File: old.txt\n*** End Patch";

    #[tokio::test]
    async fn applies_updates_adds_and_deletes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        fs::write(dir.path().join("app.py"), "def other():\n    return 1\n\ndef handler():\n    return 1\n").unwrap();
        fs::write(dir.path().join("old.txt"), "x\n").unwrap();
        let o = ApplyPatch.run(json!({"input": PATCH}), &cx).await.unwrap();
        assert!(
            o.content.contains("M app.py (+1 -1)") && o.content.contains("A notes/a.txt") && o.content.contains("D old.txt"),
            "{}",
            o.content
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("app.py")).unwrap(),
            "def other():\n    return 1\n\ndef handler():\n    return 2\n",
            "the anchor picks the right occurrence"
        );
        assert_eq!(fs::read_to_string(dir.path().join("notes/a.txt")).unwrap(), "hello\n");
        assert!(!dir.path().join("old.txt").exists());
    }

    #[tokio::test]
    async fn a_hunk_that_does_not_match_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        let patch = "*** Begin Patch\n*** Add File: b.txt\n+new\n*** Update File: a.txt\n@@\n-three\n+four\n*** End Patch";
        let e = ApplyPatch.run(json!({"input": patch}), &cx).await.unwrap_err().to_string();
        assert!(e.contains("does not match"), "{e}");
        assert!(!dir.path().join("b.txt").exists(), "nothing is written when any hunk fails");
    }

    #[test]
    fn whitespace_slips_still_match_and_crlf_is_kept() {
        let text = "a\r\n    b\r\nc\r\n";
        let h = Hunk { anchors: vec![], old: vec!["  b".into()], new: vec!["  B".into()], eof: false };
        assert_eq!(apply_hunks("f", text, &[h]).unwrap(), "a\r\n  B\r\nc\r\n");
        assert_eq!(patch_paths(PATCH), ["app.py", "notes/a.txt", "old.txt"]);
    }
}
