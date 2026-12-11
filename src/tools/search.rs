//! `search`: ranked search across the workspace in one call, backed by the local index.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, args, is_binary, open_read_path, read_open_file, scoped_file, spec, str_arg};
use crate::anchor;
use crate::message::ToolSpec;
use crate::snapshot::{MAX_FILE, walk};

const MAX_OUT: usize = 9_000;

pub struct Search;

#[derive(Deserialize)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// Which workspace paths a search covers.
type Scope = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Everything, a directory, or a glob.
fn scope(cx: &Ctx, path: Option<&str>) -> Result<Scope> {
    let Some(p) = path.map(str::trim).filter(|p| !p.is_empty() && *p != ".") else { return Ok(Box::new(|_| true)) };
    if p.contains(['*', '?', '[']) {
        let g = if p.contains('/') { p.to_string() } else { format!("**/{p}") };
        let m = globset::GlobBuilder::new(&g).literal_separator(true).build()?.compile_matcher();
        return Ok(Box::new(move |f| m.is_match(f)));
    }
    let rel = cx.rel(&cx.path(p));
    if rel.starts_with('/') {
        bail!("{p} is outside the workspace");
    }
    let dir = format!("{}/", rel.trim_end_matches('/'));
    Ok(Box::new(move |f| f == rel || f.starts_with(&dir)))
}

fn line_out(out: &mut String, i: usize, line: &str) {
    let line = line.trim_end_matches('\r');
    let cut = (0..=line.len().min(240)).rev().find(|&c| line.is_char_boundary(c)).unwrap_or(0);
    let more = if cut < line.len() { "…" } else { "" };
    let _ = writeln!(out, "  {}:{}|{}{more}", i + 1, anchor::tag(line), &line[..cut]);
}

impl Tool for Search {
    fn spec(&self) -> ToolSpec {
        spec(
            "search",
            "Find where something is in the workspace in one call. Ask with words (\"where are sessions saved\"), \
             identifiers (`save_session`, `SessionStore`), a \"quoted phrase\" or a /regex/. Results are ranked, \
             grouped by file and labeled with the function or section that holds them; exact definitions come first. \
             Lines are anchored (`LINE:TAG|text`), so you can edit them directly. Start here when you do not know where \
             something lives; use grep when you need every literal match.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "path": {"type": "string", "description": "Only search under this directory, or files matching this glob (e.g. `*.ts`)"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 30, "description": "Most results to return (default 8)"}
                },
                "required": ["query"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        format!("search {}", str_arg(input, "query"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: SearchArgs = args(input)?;
            let query = a.query.trim().to_string();
            if query.is_empty() {
                bail!("`query` is empty");
            }
            let limit = a.limit.unwrap_or(8).clamp(1, 30);
            let keep = scope(cx, a.path.as_deref())?;
            if let Some(re) = query.strip_prefix('/').and_then(|q| q.strip_suffix('/')).filter(|q| !q.is_empty()) {
                return regex_search(cx, re, &query, limit, keep).await;
            }
            let root = cx.root.clone();
            let q = query.clone();
            let index = crate::index::shared(&root);
            let found = tokio::task::spawn_blocking(move || {
                let mut ix = index.lock().unwrap_or_else(|e| e.into_inner());
                ix.refresh(&root);
                ix.search(&q, limit, &*keep)
            })
            .await?;
            let mut out = String::new();
            if !found.definitions.is_empty() {
                let defs: Vec<String> = found.definitions.iter().map(|(n, p, l)| format!("{n} {p}:{l}")).collect();
                let _ = writeln!(out, "Defined at: {}", defs.join(" · "));
            }
            if !found.files.is_empty() {
                let _ = writeln!(out, "Files named like this: {}", found.files.join(", "));
            }
            let files: Vec<&str> = {
                let mut seen = Vec::new();
                for h in &found.hits {
                    if !seen.contains(&h.path.as_str()) {
                        seen.push(h.path.as_str());
                    }
                }
                seen
            };
            for path in &files {
                let Some(file) = scoped_file(&cx.root, &cx.root.join(path)) else { continue };
                let Ok(file) = open_read_path(&file) else { continue };
                let Ok(bytes) = read_open_file(&file, MAX_FILE) else { continue };
                let text = crate::redact::redact(&String::from_utf8_lossy(&bytes));
                let lines: Vec<&str> = text.lines().collect();
                for h in found.hits.iter().filter(|h| h.path == *path) {
                    let label = h.symbol.as_deref().map(|s| format!(" · {s}")).unwrap_or_default();
                    let _ = writeln!(out, "\n{path}{label}");
                    let shown = crate::index::best_lines(&lines, h.start, h.end, &query, 8);
                    let mut prev: Option<usize> = None;
                    for i in shown {
                        if prev.is_some_and(|p| i > p + 1) {
                            out.push_str("  …\n");
                        }
                        if let Some(l) = lines.get(i) {
                            line_out(&mut out, i, l);
                        }
                        prev = Some(i);
                    }
                }
                if out.len() > MAX_OUT {
                    out.push_str("\n… more results cut; narrow the query or set `path`.\n");
                    break;
                }
            }
            let n = found.hits.len();
            if n == 0 && found.definitions.is_empty() && found.files.is_empty() {
                let note = format!(
                    "No results for {query:?} in {} files. Try other words, an identifier from nearby code, or grep for a literal string.",
                    found.searched
                );
                return Ok(Outcome::ok(note, format!("search {query} → no results")));
            }
            let s = if files.len() == 1 { "" } else { "s" };
            let summary = format!("search {query} → {n} result{} in {} file{s}", if n == 1 { "" } else { "s" }, files.len());
            Ok(Outcome::ok(out.trim_start().to_string(), summary))
        })
    }
}

/// `/regex/`: every file with a match, ranked by how many lines match.
async fn regex_search(cx: &Ctx, re: &str, query: &str, limit: usize, keep: Scope) -> Result<Outcome> {
    let re = regex::Regex::new(re)?;
    let root = cx.root.clone();
    let mut found: Vec<(usize, String, String, Vec<usize>)> = tokio::task::spawn_blocking(move || -> Result<_> {
        let files = walk(&root, &root)?;
        Ok(files
            .par_iter()
            .filter(|p| keep(p))
            .filter_map(|p| {
                let file = open_read_path(&scoped_file(&root, &root.join(p))?).ok()?;
                let bytes = read_open_file(&file, MAX_FILE).ok()?;
                if is_binary(&bytes) {
                    return None;
                }
                let text = crate::redact::redact(&String::from_utf8_lossy(&bytes));
                let hits: Vec<usize> = text.lines().enumerate().filter(|(_, l)| re.is_match(l)).map(|(i, _)| i).collect();
                (!hits.is_empty()).then(|| (hits.len(), p.clone(), text, hits))
            })
            .collect())
    })
    .await??;
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total: usize = found.iter().map(|f| f.0).sum();
    let mut out = String::new();
    for (_, path, text, hits) in found.iter().take(limit) {
        let lines: Vec<&str> = text.lines().collect();
        let _ = writeln!(out, "{path} ({} matches)", hits.len());
        for &i in hits.iter().take(6) {
            line_out(&mut out, i, lines[i]);
        }
        if hits.len() > 6 {
            let _ = writeln!(out, "  … {} more", hits.len() - 6);
        }
    }
    if found.is_empty() {
        return Ok(Outcome::ok(format!("No lines match {query}."), format!("search {query} → no results")));
    }
    if found.len() > limit {
        let _ = writeln!(out, "({} files match; showing the {limit} with the most matches)", found.len());
    }
    Ok(Outcome::ok(out, format!("search {query} → {total} matches in {} files", found.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finds_ranked_anchored_snippets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/store.rs"),
            "pub struct Store;\n\nimpl Store {\n    pub fn save_session(&self) {\n        persist();\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("src/ui.rs"), "fn draw() {}\n").unwrap();
        let cx = super::super::test_ctx(dir.path());
        let o = Search.run(json!({"query": "save_session"}), &cx).await.unwrap();
        assert!(o.content.starts_with("Defined at: save_session src/store.rs:4"), "{}", o.content);
        assert!(o.content.contains("src/store.rs · save_session"));
        assert!(o.content.contains("4:"), "anchored lines: {}", o.content);
        let r = Search.run(json!({"query": "/fn \\w+\\(/", "path": "src"}), &cx).await.unwrap();
        assert!(r.summary.contains("2 files"), "{}", r.summary);
        let none = Search.run(json!({"query": "zebra quantum"}), &cx).await.unwrap();
        assert!(none.content.starts_with("No results"));
        assert!(Search.run(json!({"query": "x", "path": "/etc"}), &cx).await.is_err());
    }
}
