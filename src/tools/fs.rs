//! File tools: read, find, grep, edit, write.

#[cfg(unix)]
use std::ffi::CStr;
use std::fmt::Write as _;
use std::fs as stdfs;
use std::io::Write as _;
#[cfg(unix)]
use std::os::{
    fd::IntoRawFd,
    unix::fs::{OpenOptionsExt, PermissionsExt},
};

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Diff, Effect, Outcome, Tool, args, is_binary, open_read_path, read_open_file, scoped_file, spec, str_arg};
use crate::anchor::{self, Op};
use crate::message::ToolSpec;
use crate::snapshot::{Digest, MAX_FILE, walk};

const READ_LINES: usize = 2000;
const LINE_CHARS: usize = 2000;

#[cfg(unix)]
fn directory_names(file: stdfs::File, _: &std::path::Path) -> std::io::Result<Vec<String>> {
    struct Dir(*mut libc::DIR);
    impl Drop for Dir {
        fn drop(&mut self) {
            unsafe { libc::closedir(self.0) };
        }
    }

    let fd = file.into_raw_fd();
    // fdopendir owns the descriptor only if it succeeds.
    let dir = unsafe { libc::fdopendir(fd) };
    if dir.is_null() {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(err);
    }
    let dir = Dir(dir);
    let mut names = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(dir.0) };
        if entry.is_null() {
            return Ok(names);
        }
        // The entry belongs to dir and stays valid until the next readdir call.
        let (name, is_dir) = unsafe { (CStr::from_ptr((*entry).d_name.as_ptr()), (*entry).d_type == libc::DT_DIR) };
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        names.push(format!("{}{}", name.to_string_lossy(), if is_dir { "/" } else { "" }));
    }
}

#[cfg(windows)]
fn directory_names(_: stdfs::File, path: &std::path::Path) -> std::io::Result<Vec<String>> {
    crate::windows_fs::directory_names(path)
}

pub struct Read;

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

impl Tool for Read {
    fn spec(&self) -> ToolSpec {
        spec(
            "read",
            "Read a text file. Each line is returned as `LINE:TAG|text`; `LINE:TAG` is the anchor \
             that `edit` uses. Reads up to 2000 lines; use `offset` (1-based) and `limit` for more. \
             A directory path lists its entries. Batch several reads in one turn when you need them.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative or absolute path"},
                    "offset": {"type": "integer", "minimum": 1, "description": "First line to show"},
                    "limit": {"type": "integer", "minimum": 1, "description": "Number of lines"}
                },
                "required": ["path"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        format!("read {}", str_arg(input, "path"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: ReadArgs = args(input)?;
            let path = cx.path(&a.path);
            let rel = cx.rel(&path);
            let file = open_read_path(&path).with_context(|| format!("{rel}: cannot open read target"))?;
            let meta = file.metadata()?;
            if meta.is_dir() {
                let mut names = directory_names(file, &path)?;
                names.sort();
                let n = names.len();
                names.truncate(500);
                return Ok(Outcome::ok(names.join("\n"), format!("list {rel}/ ({n} entries)")));
            }
            if !meta.is_file() {
                bail!("{rel} is not a regular file");
            }
            if meta.len() > MAX_FILE {
                bail!("{rel} is {} bytes; use grep or shell (head, sed -n) to inspect it", meta.len());
            }
            let bytes = read_open_file(&file, MAX_FILE)?;
            if is_binary(&bytes) {
                return Ok(Outcome::ok(format!("{rel} is a binary file ({} bytes)", bytes.len()), format!("read {rel} (binary)")));
            }
            let raw = String::from_utf8_lossy(&bytes);
            let text = crate::redact::redact(&raw);
            let lines: Vec<&str> = text.lines().collect();
            let total = lines.len();
            if total == 0 {
                cx.state.lock().unwrap().seen.insert(path, Digest::of(&bytes));
                return Ok(Outcome::ok(format!("{rel} is empty"), format!("read {rel} (empty)")));
            }
            let start = a.offset.unwrap_or(1).clamp(1, total);
            let end = (start - 1 + a.limit.unwrap_or(READ_LINES).min(READ_LINES)).min(total);
            let mut out = String::new();
            for (i, line) in lines[start - 1..end].iter().enumerate() {
                let line = line.trim_end_matches('\r');
                let tag = anchor::tag(line);
                if line.len() > LINE_CHARS {
                    let cut = (0..=LINE_CHARS).rev().find(|&i| line.is_char_boundary(i)).unwrap_or(0);
                    let _ = writeln!(out, "{}:{tag}|{}… [+{} chars]", start + i, &line[..cut], line.len() - cut);
                } else {
                    let _ = writeln!(out, "{}:{tag}|{line}", start + i);
                }
            }
            if start > 1 || end < total {
                let _ = write!(out, "(lines {start}-{end} of {total}");
                if end < total {
                    let _ = write!(out, "; continue with offset={}", end + 1);
                }
                out.push_str(")\n");
            }
            if start == 1 && end == total && text == raw && lines.iter().all(|line| line.len() <= LINE_CHARS) {
                cx.state.lock().unwrap().seen.insert(path, Digest::of(&bytes));
            }
            Ok(Outcome::ok(out, format!("read {rel} ({start}-{end} of {total} lines)")))
        })
    }
}

pub struct Find;

#[derive(Deserialize)]
struct FindArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
}

impl Tool for Find {
    fn spec(&self) -> ToolSpec {
        spec(
            "find",
            "Find files by glob, e.g. `**/*.rs`, `src/**/test_*.py`, `Cargo.toml`. A pattern without \
             `/` matches at any depth. Respects .gitignore. Returns up to 500 paths.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "Directory to search (default: workspace root)"}
                },
                "required": ["pattern"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        format!("find {}", str_arg(input, "pattern"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: FindArgs = args(input)?;
            let dir = cx.path(a.path.as_deref().unwrap_or("."));
            open_read_path(&dir)?;
            let pattern = if a.pattern.contains('/') { a.pattern.clone() } else { format!("**/{}", a.pattern) };
            let glob = globset::GlobBuilder::new(&pattern).literal_separator(true).build()?.compile_matcher();
            let base = cx.rel(&dir);
            let scope = if dir.starts_with(&cx.root) { &cx.root } else { &dir };
            let hits: Vec<String> = walk(scope, &dir)?
                .into_iter()
                .filter(|p| {
                    let local =
                        if base.is_empty() { p.as_str() } else { p.strip_prefix(&base).map_or(p.as_str(), |s| s.trim_start_matches('/')) };
                    glob.is_match(local) || glob.is_match(p)
                })
                .collect();
            let n = hits.len();
            let mut body = hits.into_iter().take(500).collect::<Vec<_>>().join("\n");
            if n == 0 {
                body = format!("no files match {}", a.pattern);
            } else if n > 500 {
                let _ = write!(body, "\n({n} matches; showing 500 — narrow the pattern)");
            }
            Ok(Outcome::ok(body, format!("find {} ({n} files)", a.pattern)))
        })
    }
}

pub struct Grep;

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    #[serde(default)]
    context: usize,
    #[serde(default)]
    limit: Option<usize>,
}

impl Tool for Grep {
    fn spec(&self) -> ToolSpec {
        spec(
            "grep",
            "Search file contents with a Rust regex. Matches come back as anchored lines \
             (`LINE:TAG|text`) grouped by file, so you can edit them directly. Respects .gitignore.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "File or directory (default: workspace root)"},
                    "glob": {"type": "string", "description": "Only search files matching this glob, e.g. `*.ts`"},
                    "ignore_case": {"type": "boolean"},
                    "context": {"type": "integer", "minimum": 0, "maximum": 10, "description": "Lines of context"},
                    "limit": {"type": "integer", "minimum": 1, "description": "Max matches (default 100)"}
                },
                "required": ["pattern"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        format!("grep {}", str_arg(input, "pattern"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: GrepArgs = args(input)?;
            let re = regex::RegexBuilder::new(&a.pattern).case_insensitive(a.ignore_case).build()?;
            let target = cx.path(a.path.as_deref().unwrap_or("."));
            let file = open_read_path(&target)?;
            let single = file.metadata()?.is_file();
            let scope = if target.starts_with(&cx.root) { &cx.root } else { &target };
            let files = if single { vec![cx.rel(&target)] } else { walk(scope, &target)? };
            let glob = match &a.glob {
                Some(g) => {
                    let g = if g.contains('/') { g.clone() } else { format!("**/{g}") };
                    Some(globset::GlobBuilder::new(&g).literal_separator(true).build()?.compile_matcher())
                }
                None => None,
            };
            let ctx_lines = a.context.min(10);
            let limit = a.limit.unwrap_or(100).max(1);
            let mut found: Vec<(String, String, Vec<usize>)> = files
                .par_iter()
                .filter(|p| glob.as_ref().is_none_or(|g| g.is_match(p.as_str())))
                .filter_map(|p| {
                    let bytes = if single {
                        read_open_file(&file, MAX_FILE).ok()?
                    } else {
                        let path = scoped_file(scope, &scope.join(p))?;
                        read_open_file(&open_read_path(&path).ok()?, MAX_FILE).ok()?
                    };
                    if is_binary(&bytes) {
                        return None;
                    }
                    let raw = String::from_utf8_lossy(&bytes);
                    if !raw.lines().any(|line| re.is_match(line)) {
                        return None;
                    }
                    let text = crate::redact::redact(&raw);
                    let hits: Vec<usize> = text.lines().enumerate().filter(|(_, l)| re.is_match(l)).map(|(i, _)| i).collect();
                    (!hits.is_empty()).then(|| (p.clone(), text, hits))
                })
                .collect();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            let total: usize = found.iter().map(|f| f.2.len()).sum();
            let mut out = String::new();
            let mut remaining = limit;
            for (path, text, hits) in &found {
                if remaining == 0 {
                    break;
                }
                let hits = &hits[..hits.len().min(remaining)];
                remaining -= hits.len();
                let lines: Vec<&str> = text.lines().collect();
                let mut shown: Vec<usize> =
                    hits.iter().flat_map(|&h| h.saturating_sub(ctx_lines)..=(h + ctx_lines).min(lines.len() - 1)).collect();
                shown.sort_unstable();
                shown.dedup();
                let _ = writeln!(out, "{path}");
                let mut prev: Option<usize> = None;
                for i in shown {
                    if prev.is_some_and(|p| i > p + 1) {
                        out.push_str("  …\n");
                    }
                    let line = lines[i].trim_end_matches('\r');
                    let cut = (0..=line.len().min(300)).rev().find(|&c| line.is_char_boundary(c)).unwrap_or(0);
                    let more = if cut < line.len() { "…" } else { "" };
                    let _ = writeln!(out, "  {}:{}|{}{more}", i + 1, anchor::tag(line), &line[..cut]);
                    prev = Some(i);
                }
            }
            if total == 0 {
                out = format!("no matches for /{}/", a.pattern);
            } else if total > limit {
                let _ = writeln!(out, "({total} matches in {} files; showing {limit} — narrow the search)", found.len());
            }
            Ok(Outcome::ok(out, format!("grep /{}/ ({total} matches in {} files)", a.pattern, found.len())))
        })
    }
}

fn comment_marks(path: &std::path::Path) -> &'static [&'static str] {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "py" | "sh" | "bash" | "yaml" | "yml" | "toml" | "ini" | "rb" | "pl" => &["#"],
        "rs" | "js" | "jsx" | "ts" | "tsx" | "go" | "c" | "cc" | "cpp" | "h" | "hpp" | "java" | "cs" => &["//"],
        "md" | "markdown" | "txt" => &[],
        _ => &["#", "//"],
    }
}

fn uncommented<'a>(line: &'a str, marks: &[&str]) -> &'a str {
    let line = line.trim_start();
    for mark in marks {
        if let Some(rest) = line.strip_prefix(mark) {
            return rest.trim_start();
        }
    }
    line
}

fn comments_code_out(path: &std::path::Path, old: &str, new: &str) -> bool {
    let marks = comment_marks(path);
    if marks.is_empty() {
        return false;
    }
    let before: Vec<&str> = old.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let after: Vec<&str> = new.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if before.is_empty() || after.len() > before.len() {
        return false;
    }
    let mut commented = 0;
    for line in &after {
        let plain = uncommented(line, marks);
        let exact = before.iter().any(|old| old.trim_start() == *line);
        if !exact && !before.iter().any(|old| old.trim_start() == plain) {
            return false;
        }
        if !exact && plain != *line {
            commented += 1;
        }
    }
    commented > 0
}

pub struct Edit;

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    edits: Vec<Op>,
}

impl Tool for Edit {
    fn spec(&self) -> ToolSpec {
        spec(
            "edit",
            "Edit an existing file with one or more operations, applied atomically against the \
             version you last saw. Address lines with anchors from `read`/`grep` (`\"12:a3f\"`):\n\
             - `{\"range\": [\"12:a3f\", \"15:0c1\"], \"text\": \"...\"}` replaces lines 12-15 inclusive (empty text deletes them)\n\
             - `{\"after\": \"20:9be\", \"text\": \"...\"}` inserts after line 20 (`\"0\"` = top of file)\n\
             - `{\"old\": \"exact text\", \"new\": \"...\", \"all\": false}` replaces a unique exact substring\n\
             `text` is the complete new content of those lines, with indentation. If an anchor is \
             stale the edit is rejected and the current lines are returned. The response shows fresh \
             anchors around each change, so you can chain edits without re-reading.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "range": {"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 2},
                                "after": {"type": "string"},
                                "text": {"type": "string"},
                                "old": {"type": "string"},
                                "new": {"type": "string"},
                                "all": {"type": "boolean"}
                            }
                        }
                    }
                },
                "required": ["path", "edits"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Write
    }

    fn title(&self, input: &Value) -> String {
        format!("edit {}", str_arg(input, "path"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let mut a: EditArgs = args(input).map_err(|e| {
                anyhow::anyhow!(
                    "invalid edit arguments: {}. Each `edits` item must use `range` + `text`, `after` + `text`, or `old` + `new`.",
                    e
                )
            })?;
            let write_lock = cx.lock_live_workspace_write()?;
            if cx.small && a.edits.len() > 1 {
                a.edits.truncate(1);
            }
            for op in &mut a.edits {
                match op {
                    anchor::Op::Replace { text, .. } | anchor::Op::Insert { text, .. } => *text = anchor::strip_display_prefixes(text),
                    anchor::Op::Exact { new, .. } => *new = anchor::strip_display_prefixes(new),
                }
            }
            let path = cx.writable(&a.path)?;
            let rel = cx.rel(&path);
            let bytes = read_for_write(&path).with_context(|| format!("cannot open {rel} for editing; use `write` to create it"))?;
            if is_binary(&bytes) {
                bail!("{rel} is binary");
            }
            let before = String::from_utf8(bytes).with_context(|| format!("{rel} is not valid UTF-8"))?;
            for op in &a.edits {
                let comments_out = match op {
                    anchor::Op::Exact { old, new, .. } => {
                        let old = anchor::canonical_exact_old(&before, old);
                        comments_code_out(&path, &old, new)
                    }
                    anchor::Op::Replace { range, text } => {
                        anchor::range_text(&before, range).ok().is_some_and(|old| comments_code_out(&path, &old, text))
                    }
                    anchor::Op::Insert { .. } => false,
                };
                if comments_out {
                    bail!("the edit only comments out executable code; change the logic instead of disabling it");
                }
            }
            let applied = anchor::apply(&before, &a.edits)?;
            if applied.text.len() as u64 > MAX_FILE {
                bail!("the edited file would exceed the snapshot size limit");
            }
            if applied.text == before {
                bail!(
                    "the edits leave {rel} unchanged; repeating this edit cannot help. Reconcile all test expectations or probe uncertain language semantics, then choose a different edit"
                );
            }
            cx.recheck_write(&path)?;
            replace_file(&path, applied.text.as_bytes())?;
            invalidate_python_cache(&path);
            drop(write_lock);
            {
                let mut st = cx.state.lock().unwrap();
                if st.seen.remove(&path) == Some(Digest::of(before.as_bytes())) {
                    st.seen.insert(path.clone(), Digest::of(applied.text.as_bytes()));
                }
            }
            let (add, del) = line_delta(&before, &applied.text);
            let echo = anchor::echo(&applied.text, &applied.touched);
            let mut warn: String = applied.warnings.iter().map(|w| format!("\n{w}")).collect();
            let broken = super::syntax::check(&path).await;
            if let Some(e) = &broken {
                warn.push_str(&super::syntax::note(&rel, e));
            }
            let flag = if broken.is_some() { " · does not parse" } else { "" };
            Ok(Outcome {
                content: format!("Edited {rel} (+{add} -{del}). Current lines around each change:\n{echo}{warn}"),
                summary: format!("edit {rel} (+{add} -{del}){flag}"),
                error: false,
                diff: Some(Diff { path: rel, before, after: applied.text }),
                image: None,
                pictures: Vec::new(),
            })
        })
    }
}

pub struct Write;

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
}

impl Tool for Write {
    fn spec(&self) -> ToolSpec {
        spec(
            "write",
            "Create a file, or replace one entirely. Parent directories are created. Replacing an \
             existing file requires that you have read all of it and it has not changed since; \
             prefer `edit` for changes to existing files. Small writes return fresh anchors, so a \
             follow-up correction can use them without guessing or re-reading.",
            json!({
                "type": "object",
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                "required": ["path", "content"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Write
    }

    fn title(&self, input: &Value) -> String {
        format!("write {}", str_arg(input, "path"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let mut a: WriteArgs = args(input)?;
            let write_lock = cx.lock_live_workspace_write()?;
            a.content = anchor::strip_display_prefixes(&a.content);
            if a.content.len() as u64 > MAX_FILE {
                bail!("content exceeds the snapshot size limit");
            }
            let path = cx.writable(&a.path)?;
            let rel = cx.rel(&path);
            let before = match read_for_write(&path) {
                Ok(bytes) => {
                    let seen = cx.state.lock().unwrap().seen.get(&path).copied();
                    if seen != Some(Digest::of(&bytes)) {
                        bail!("{rel} exists and has changed since you last read it in full; read it first");
                    }
                    let text = String::from_utf8(bytes).with_context(|| format!("{rel} is not valid UTF-8"))?;
                    if crate::redact::redact(&text) != text {
                        bail!("cannot replace {rel} in full because it contains redacted text; use a targeted edit");
                    }
                    Some(text)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e).with_context(|| format!("cannot read {rel} before writing")),
            };
            cx.recheck_write(&path)?;
            if let Some(parent) = path.parent() {
                stdfs::create_dir_all(parent)?;
            }
            cx.recheck_write(&path)?;
            let verb = if before.is_some() {
                replace_file(&path, a.content.as_bytes())?;
                "Rewrote"
            } else {
                #[cfg(unix)]
                let mut builder = tempfile::Builder::new();
                #[cfg(unix)]
                builder.permissions(stdfs::Permissions::from_mode(0o666));
                #[cfg(windows)]
                let builder = tempfile::Builder::new();
                let mut f = builder.tempfile_in(path.parent().context("missing parent directory")?)?;
                f.write_all(a.content.as_bytes())?;
                f.as_file().sync_all()?;
                f.persist_noclobber(&path).with_context(|| format!("creating {rel}"))?;
                if let Some(parent) = path.parent() {
                    crate::snapshot::sync_dir(parent);
                }
                "Created"
            };
            invalidate_python_cache(&path);
            drop(write_lock);
            let broken = super::syntax::check(&path).await;
            cx.state.lock().unwrap().seen.insert(path, Digest::of(a.content.as_bytes()));
            let lines = a.content.lines().count();
            let anchor_echo = if lines <= 200 && a.content.len() <= 12_000 {
                format!("\n\nFresh anchors:\n{}", anchor::render(1, a.content.lines()))
            } else {
                String::new()
            };
            let warn = broken.as_deref().map(|e| super::syntax::note(&rel, e)).unwrap_or_default();
            let flag = if broken.is_some() { " · does not parse" } else { "" };
            Ok(Outcome {
                content: format!("{verb} {rel} ({lines} lines){warn}{anchor_echo}"),
                summary: format!("write {rel} ({lines} lines){flag}"),
                error: false,
                diff: Some(Diff { path: rel, before: before.unwrap_or_default(), after: a.content }),
                image: None,
                pictures: Vec::new(),
            })
        })
    }
}

pub(super) fn invalidate_python_cache(path: &std::path::Path) {
    if path.extension().and_then(|e| e.to_str()) != Some("py") {
        return;
    }
    let (Some(parent), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else { return };
    let cache = parent.join("__pycache__");
    let Ok(meta) = stdfs::symlink_metadata(&cache) else { return };
    if !meta.is_dir() {
        return;
    }
    #[cfg(windows)]
    if crate::windows_fs::is_reparse(&meta) {
        return;
    }
    let prefix = format!("{stem}.cpython-");
    if let Ok(entries) = stdfs::read_dir(cache) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with(&prefix) && name.ends_with(".pyc") {
                let _ = stdfs::remove_file(entry.path());
            }
        }
    }
}

pub(super) fn read_for_write(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = open_read_path(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "file exceeds the snapshot size limit"));
    }
    Ok(bytes)
}

fn replace_file(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    let existing = stdfs::OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    #[cfg(windows)]
    let existing = open_read_path(path)?;
    let mode = crate::snapshot::portable_mode(&existing.metadata()?.permissions());
    #[cfg(windows)]
    drop(existing);
    crate::snapshot::durable_write(path, bytes, Some(mode))
}

pub fn line_delta(before: &str, after: &str) -> (usize, usize) {
    let diff = similar::TextDiff::from_lines(before, after);
    diff.iter_all_changes().fold((0, 0), |(a, d), c| match c.tag() {
        similar::ChangeTag::Insert => (a + 1, d),
        similar::ChangeTag::Delete => (a, d + 1),
        similar::ChangeTag::Equal => (a, d),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_ctx;

    #[test]
    #[cfg(unix)]
    fn python_cache_cleanup_does_not_follow_a_symlinked_cache_dir() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let source = dir.path().join("x.py");
        stdfs::write(
            &source, "x = 1
",
        )
        .unwrap();
        let cached = outside.path().join("x.cpython-312.pyc");
        stdfs::write(&cached, "bytecode").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("__pycache__")).unwrap();
        invalidate_python_cache(&source);
        assert!(cached.exists());
    }

    async fn run(tool: &dyn Tool, cx: &Ctx, input: Value) -> Outcome {
        match tool.run(input, cx).await {
            Ok(o) => o,
            Err(e) => Outcome::fail(e.to_string()),
        }
    }

    #[tokio::test]
    async fn read_edit_roundtrip_with_anchors() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        stdfs::write(dir.path().join("a.py"), "def f():\n    return 1\n").unwrap();
        let r = run(&Read, &cx, json!({"path": "a.py"})).await;
        assert!(!r.error, "{}", r.content);
        let anchor2 = r.content.lines().nth(1).unwrap().split('|').next().unwrap().to_string();
        let e = run(&Edit, &cx, json!({"path": "a.py", "edits": [{"range": [anchor2, anchor2], "text": "    return 2"}]})).await;
        assert!(!e.error, "{}", e.content);
        assert_eq!(stdfs::read_to_string(dir.path().join("a.py")).unwrap(), "def f():\n    return 2\n");
        assert!(e.content.contains("2:"), "{}", e.content);
        let stale = run(&Edit, &cx, json!({"path": "a.py", "edits": [{"range": [anchor2, anchor2], "text": "x"}]})).await;
        assert!(stale.error && stale.content.contains("stale"), "{}", stale.content);
    }

    #[tokio::test]
    async fn small_read_returns_anchored_file_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut cx = test_ctx(dir.path());
        cx.small = true;
        stdfs::write(dir.path().join("a.py"), "def f():\n    return 1\n").unwrap();
        let r = run(&Read, &cx, json!({"path": "a.py"})).await;
        assert!(r.content.starts_with("1:"), "{}", r.content);
        assert!(r.content.contains("|def f():"), "{}", r.content);
        assert!(r.content.contains("|    return 1"), "{}", r.content);
    }

    #[tokio::test]
    async fn anchored_comment_only_edit_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let original = "def f():\n    run()\n";
        stdfs::write(dir.path().join("a.py"), original).unwrap();
        let read = run(&Read, &cx, json!({"path":"a.py"})).await;
        let anchor = read.content.lines().nth(1).unwrap().split('|').next().unwrap();
        let r = run(&Edit, &cx, json!({"path":"a.py","edits":[{"range":[anchor,anchor],"text":"    # run()"}]})).await;
        assert!(r.error && r.content.contains("comments out"), "{}", r.content);
        assert_eq!(stdfs::read_to_string(dir.path().join("a.py")).unwrap(), original);
    }

    #[tokio::test]
    async fn write_refuses_unseen_overwrite_and_outside_paths() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        stdfs::write(dir.path().join("keep.txt"), "mine").unwrap();
        let w = run(&Write, &cx, json!({"path": "keep.txt", "content": "theirs"})).await;
        assert!(w.error);
        run(&Read, &cx, json!({"path": "keep.txt"})).await;
        let w = run(&Write, &cx, json!({"path": "keep.txt", "content": "theirs"})).await;
        assert!(!w.error, "{}", w.content);
        let out = run(&Write, &cx, json!({"path": "../escape.txt", "content": "x"})).await;
        assert!(out.error && out.content.contains("outside"));
        let nested = run(&Write, &cx, json!({"path": "a/b/c.txt", "content": "x\n"})).await;
        assert!(!nested.error && dir.path().join("a/b/c.txt").exists());
    }

    #[tokio::test]
    async fn absolute_alias_root_targets_read_and_write_the_private_copy() {
        let alias = tempfile::tempdir().unwrap();
        let copy = tempfile::tempdir().unwrap();
        stdfs::write(alias.path().join("f.txt"), "original\n").unwrap();
        let mut cx = test_ctx(copy.path());
        cx.alias_root = Some(alias.path().to_path_buf());
        assert_eq!(cx.path(alias.path().to_str().unwrap()), crate::snapshot::canonical_root(copy.path()));
        let path = alias.path().join("f.txt").to_string_lossy().into_owned();

        let write = run(&Write, &cx, json!({"path": path, "content": "copy\n"})).await;
        assert!(!write.error, "{}", write.content);
        assert_eq!(stdfs::read_to_string(copy.path().join("f.txt")).unwrap(), "copy\n");
        assert_eq!(stdfs::read_to_string(alias.path().join("f.txt")).unwrap(), "original\n");

        let read = run(&Read, &cx, json!({"path": alias.path().join("f.txt").to_string_lossy()})).await;
        assert!(!read.error && read.content.contains("copy"), "{}", read.content);
    }

    #[tokio::test]
    async fn small_write_returns_fresh_anchors_that_edit_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let w = run(&Write, &cx, json!({"path": "new.txt", "content": "one\ntwo\nthree\n"})).await;
        assert!(!w.error, "{}", w.content);
        assert!(w.content.contains("Fresh anchors:\n1:"), "{}", w.content);
        let anchor = w.content.lines().find(|line| line.contains("|two")).unwrap().split('|').next().unwrap();
        let e = run(&Edit, &cx, json!({"path": "new.txt", "edits": [{"range": [anchor, anchor], "text": "TWO"}]})).await;
        assert!(!e.error, "{}", e.content);
        assert_eq!(stdfs::read_to_string(dir.path().join("new.txt")).unwrap(), "one\nTWO\nthree\n");
    }

    #[tokio::test]
    async fn a_clipped_line_is_not_a_full_read() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let original = "x".repeat(LINE_CHARS + 1);
        stdfs::write(dir.path().join("one.txt"), &original).unwrap();
        let read = run(&Read, &cx, json!({"path":"one.txt"})).await;
        assert!(read.content.contains('…'));
        assert!(run(&Write, &cx, json!({"path":"one.txt","content":"shortened"})).await.error);
        assert_eq!(stdfs::read_to_string(dir.path().join("one.txt")).unwrap(), original);
    }

    #[tokio::test]
    async fn a_targeted_edit_is_not_a_full_read() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        stdfs::write(dir.path().join("draft"), "title\nnotes").unwrap();
        assert!(!run(&Edit, &cx, json!({"path":"draft","edits":[{"old":"title","new":"heading"}]})).await.error);
        assert!(run(&Write, &cx, json!({"path":"draft","content":"heading"})).await.error);
        assert_eq!(stdfs::read_to_string(dir.path().join("draft")).unwrap(), "heading\nnotes");
    }

    #[tokio::test]
    async fn a_redacted_read_preserves_the_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let file = dir.path().join("settings");
        let original = "BUILD_TOKEN=TestValue12345\nprofile=local";
        stdfs::write(&file, original).unwrap();
        let read = run(&Read, &cx, json!({"path":"settings"})).await;
        assert!(read.content.contains(crate::redact::MARK) && !read.content.contains("TestValue12345"));
        assert!(run(&Write, &cx, json!({"path":"settings","content":"profile=local"})).await.error);
        assert_eq!(stdfs::read_to_string(file).unwrap(), original);
    }

    #[tokio::test]
    async fn find_and_grep() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        stdfs::create_dir_all(dir.path().join("src/net")).unwrap();
        stdfs::write(dir.path().join("src/net/http.rs"), "fn get() {}\nfn post() {}\n").unwrap();
        stdfs::write(dir.path().join("src/lib.rs"), "mod net;\n").unwrap();
        stdfs::write(dir.path().join("README.md"), "get started\n").unwrap();
        let f = run(&Find, &cx, json!({"pattern": "*.rs"})).await;
        assert_eq!(f.content, "src/lib.rs\nsrc/net/http.rs");
        let g = run(&Grep, &cx, json!({"pattern": "fn (get|post)", "glob": "*.rs"})).await;
        assert!(g.content.starts_with("src/net/http.rs\n  1:"), "{}", g.content);
        assert!(g.summary.contains("2 matches in 1 files"), "{}", g.summary);
        let none = run(&Grep, &cx, json!({"pattern": "nothing_here"})).await;
        assert!(none.content.starts_with("no matches"));
    }
}
