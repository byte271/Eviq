//! A local search index of the workspace: ranked code search in one call.
//!
//! Text is cut into code-aware terms: identifiers are split at `snake_case` and `camelCase`
//! boundaries, words are lightly stemmed, and CJK text becomes overlapping pairs. Files are cut
//! into chunks at declarations (from the outline patterns), so a hit lands on the function or
//! section that holds it. Queries are ranked with BM25 plus boosts for matching declarations, file
//! paths and exact identifiers. The index lives in memory, is built in the background when a
//! session starts, and refreshes only files whose size or modification time changed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use rayon::prelude::*;
use regex::Regex;

use crate::snapshot::{MAX_FILE, walk};

/// Files larger than this are searched by name only; they are almost always data or bundles.
const MAX_INDEXED: u64 = 1 << 20;
/// Longest chunk; longer declarations are split into windows.
const CHUNK: usize = 80;
const K1: f32 = 1.2;
const B: f32 = 0.75;

struct Chunk {
    /// First and last line, zero-based and inclusive.
    start: u32,
    end: u32,
    /// The declaration the chunk starts with, if any.
    symbol: Option<String>,
    /// Term ids of the declaration's name.
    symbol_terms: Vec<u32>,
    /// Sorted term ids and their counts.
    terms: Vec<(u32, u16)>,
    len: u32,
}

struct File {
    mtime: Option<SystemTime>,
    size: u64,
    /// Term ids of the path, for path matches.
    path_terms: Vec<u32>,
    chunks: Vec<Chunk>,
}

#[derive(Default)]
pub struct Index {
    files: HashMap<String, File>,
    ids: HashMap<String, u32>,
    /// Chunks containing each term id.
    df: Vec<u32>,
    chunks: usize,
    total_len: u64,
}

pub struct Hit {
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub symbol: Option<String>,
    /// Share of the query's terms the chunk contains.
    pub coverage: f32,
}

pub struct Found {
    pub hits: Vec<Hit>,
    /// Exact declaration matches: (name, path, line).
    pub definitions: Vec<(String, String, usize)>,
    /// Paths whose name matches the query.
    pub files: Vec<String>,
    pub searched: usize,
    /// Distinct query terms the index knows.
    pub terms: usize,
}

static INDEXES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Index>>>>> = LazyLock::new(Mutex::default);

/// The index for `root`, shared by every search in this process.
pub fn shared(root: &Path) -> Arc<Mutex<Index>> {
    INDEXES.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_path_buf()).or_default().clone()
}

/// Builds the index for `root` on a background thread, so the first search is instant.
pub fn warm(root: &Path) {
    let root = root.to_path_buf();
    let _ = std::thread::Builder::new().name("eviq-index".into()).spawn(move || {
        let index = shared(&root);
        let mut ix = index.lock().unwrap_or_else(|e| e.into_inner());
        ix.refresh(&root);
    });
}

const STOP: &[&str] = &[
    "the",
    "a",
    "an",
    "to",
    "of",
    "in",
    "on",
    "for",
    "and",
    "or",
    "is",
    "are",
    "was",
    "be",
    "it",
    "its",
    "this",
    "that",
    "these",
    "those",
    "where",
    "what",
    "which",
    "who",
    "how",
    "why",
    "when",
    "does",
    "do",
    "did",
    "can",
    "could",
    "should",
    "would",
    "we",
    "you",
    "me",
    "my",
    "our",
    "find",
    "show",
    "all",
    "any",
    "some",
    "with",
    "from",
    "by",
    "into",
    "about",
    "code",
    "there",
    "here",
    "please",
    "look",
    "search",
    "place",
    "part",
    "logic",
    "thing",
    "implemented",
    "implementation",
    "defined",
    "handled",
    "happens",
    "happen",
    "located",
];

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff)
}

/// Light stemming so that `save`, `saves`, `saved` and `saving` meet.
fn stem(w: &str) -> String {
    let mut s = w.to_string();
    for suffix in ["ies", "sses", "ing", "ed", "es", "s"] {
        if s.len() > suffix.len() + 2 && s.ends_with(suffix) && !(suffix == "s" && (s.ends_with("ss") || s.ends_with("us"))) {
            s.truncate(s.len() - suffix.len());
            match suffix {
                "ies" => s.push('y'),
                "sses" => s.push_str("ss"),
                _ => {}
            }
            let b = s.as_bytes();
            if (suffix == "ing" || suffix == "ed") && b.len() > 2 && b[b.len() - 1] == b[b.len() - 2] && !b"lsz".contains(&b[b.len() - 1]) {
                s.pop();
            }
            break;
        }
    }
    if s.len() > 3 && s.ends_with('e') {
        s.pop();
    }
    s
}

/// The parts of an identifier: `parseHTTPResponse2` → parse, http, response.
fn parts(word: &str) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|k| chars[k]);
        let next = chars.get(i + 1).copied();
        let boundary = c == '_'
            || c == '$'
            || prev.is_some_and(|p| p.is_lowercase() && c.is_uppercase())
            || prev.is_some_and(|p| p.is_uppercase() && c.is_uppercase() && next.is_some_and(char::is_lowercase))
            || prev.is_some_and(|p| p.is_ascii_digit() != c.is_ascii_digit());
        if boundary && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if c != '_' && c != '$' {
            cur.extend(c.to_lowercase());
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.retain(|p| p.len() >= 2 && !p.chars().all(|c| c.is_ascii_digit()));
    out
}

/// Terms of one identifier or word: whole (when it has parts) and each part, stemmed.
fn word_terms(word: &str, out: &mut Vec<String>) {
    let p = parts(word);
    let whole = word.to_lowercase().replace('$', "");
    if p.len() > 1 && whole.len() >= 2 {
        out.push(whole);
    }
    out.extend(p.iter().map(|p| stem(p)));
}

/// Splits text into terms, remembering each word's terms: code repeats its identifiers.
#[derive(Default)]
struct Tokenizer {
    memo: HashMap<String, Vec<String>>,
}

impl Tokenizer {
    /// Calls `f` with every term of `text`, in order.
    fn each(&mut self, text: &str, f: &mut dyn FnMut(&str)) {
        let mut start: Option<usize> = None;
        let mut cjk: Vec<char> = Vec::new();
        let memo = &mut self.memo;
        let mut word = |w: &str, f: &mut dyn FnMut(&str)| {
            if !memo.contains_key(w) {
                let mut t = Vec::new();
                word_terms(w, &mut t);
                if memo.len() >= 50_000 {
                    t.iter().for_each(|t| f(t));
                    return;
                }
                memo.insert(w.to_string(), t);
            }
            for t in &memo[w] {
                f(t);
            }
        };
        let flush_cjk = |cjk: &mut Vec<char>, f: &mut dyn FnMut(&str)| {
            if cjk.len() == 1 {
                f(&cjk[0].to_string());
            }
            for w in cjk.windows(2) {
                f(&w.iter().collect::<String>());
            }
            cjk.clear();
        };
        for (i, c) in text.char_indices() {
            let in_word = !is_cjk(c) && (c.is_alphanumeric() || c == '_' || c == '$');
            if in_word {
                if start.is_none() {
                    flush_cjk(&mut cjk, f);
                    start = Some(i);
                }
                continue;
            }
            if let Some(s) = start.take() {
                word(&text[s..i], f);
            }
            if is_cjk(c) {
                cjk.push(c);
            } else {
                flush_cjk(&mut cjk, f);
            }
        }
        if let Some(s) = start {
            word(&text[s..], f);
        }
        flush_cjk(&mut cjk, f);
    }

    fn push(&mut self, text: &str, out: &mut Vec<String>) {
        self.each(text, &mut |t| out.push(t.to_string()));
    }

    /// Adds the terms of `text` to `counts`; returns how many there were.
    fn count(&mut self, text: &str, counts: &mut HashMap<String, u16>) -> usize {
        let mut n = 0;
        self.each(text, &mut |t| {
            n += 1;
            match counts.get_mut(t) {
                Some(c) => *c = c.saturating_add(1),
                None => {
                    counts.insert(t.to_string(), 1);
                }
            }
        });
        n
    }
}

/// Terms of a text: each identifier whole and in parts, stemmed; CJK as character pairs.
pub fn terms(text: &str, out: &mut Vec<String>) {
    Tokenizer::default().push(text, out);
}

const KEYWORDS: &[&str] = &[
    "pub",
    "fn",
    "struct",
    "enum",
    "trait",
    "impl",
    "mod",
    "type",
    "union",
    "async",
    "const",
    "unsafe",
    "extern",
    "def",
    "class",
    "function",
    "interface",
    "namespace",
    "export",
    "default",
    "abstract",
    "declare",
    "let",
    "var",
    "func",
    "record",
    "object",
    "fun",
    "module",
    "defmodule",
    "defp",
    "defmacro",
    "message",
    "service",
    "rpc",
    "protocol",
    "extension",
    "data",
    "newtype",
    "instance",
    "public",
    "private",
    "protected",
    "static",
    "final",
    "override",
    "virtual",
    "internal",
    "sealed",
    "open",
    "suspend",
    "local",
    "create",
    "or",
    "replace",
    "table",
    "view",
    "procedure",
    "index",
    "macro_rules",
    "crate",
    "self",
    "super",
    "readonly",
    "get",
    "set",
];

static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z_$][A-Za-z0-9_$]*").expect("valid regex"));

/// The name a declaration line declares.
pub fn symbol_name(line: &str) -> Option<String> {
    let t = line.trim();
    if t.starts_with('#') {
        let h = t.trim_start_matches('#').trim();
        return (!h.is_empty()).then(|| h.chars().take(80).collect());
    }
    // Go methods name their receiver first: `func (r *R) Name(`.
    let t = match t.strip_prefix("func (") {
        Some(rest) => rest.split_once(')').map_or(t, |x| x.1),
        None => t,
    };
    let keyword = |w: &str| KEYWORDS.contains(&w.to_ascii_lowercase().as_str());
    if let Some(p) = t.find('(') {
        let before = &t[..p];
        if let Some(name) = IDENT.find_iter(before).map(|m| m.as_str()).filter(|w| !keyword(w)).last() {
            return Some(name.to_string());
        }
    }
    // Drop generic parameters, then take the first name after a keyword (`impl X for Y` → Y).
    let mut plain = String::new();
    let mut depth = 0;
    for c in t.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let plain = plain.rsplit_once(" for ").map_or(plain.as_str(), |x| x.1);
    let words: Vec<&str> = IDENT.find_iter(plain).map(|m| m.as_str()).collect();
    let first_kw = words.iter().position(|w| keyword(w));
    words.iter().skip(first_kw.map_or(0, |k| k + 1)).find(|w| !keyword(w)).map(|w| w.to_string())
}

fn ext(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |x| x.1)
}

/// Chunks of a file: one per declaration, windows for long ones and for text without any.
fn chunk_lines(path: &str, text: &str) -> Vec<(usize, usize, Option<String>)> {
    let lines: Vec<&str> = text.lines().collect();
    let n = lines.len();
    if n == 0 {
        return Vec::new();
    }
    let mut starts: Vec<(usize, Option<String>)> = Vec::new();
    if let Some(re) = crate::tools::outline_pattern(ext(path)) {
        for (i, l) in lines.iter().enumerate() {
            if re.is_match(l) {
                starts.push((i, symbol_name(l)));
            }
        }
    }
    if starts.first().is_none_or(|s| s.0 > 0) {
        starts.insert(0, (0, None));
    }
    let mut out = Vec::new();
    for (k, (s, sym)) in starts.iter().enumerate() {
        let e = starts.get(k + 1).map_or(n, |x| x.0);
        let mut a = *s;
        while a < e {
            let b = (a + CHUNK).min(e);
            out.push((a, b - 1, if a == *s { sym.clone() } else { sym.clone().map(|s| format!("{s} (cont.)")) }));
            a = b;
        }
    }
    out
}

/// A chunk before term ids are assigned: first and last line, declaration, distinct terms with
/// their counts, and the number of terms.
type RawChunk = (usize, usize, Option<String>, Vec<(String, u16)>, usize);

/// What a file contributes before term ids are assigned.
struct Parsed {
    path: String,
    mtime: Option<SystemTime>,
    size: u64,
    chunks: Vec<RawChunk>,
}

fn parse(root: &Path, path: &str) -> Option<Parsed> {
    let full = root.join(path);
    let file = crate::tools::open_read_path(&full).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta.modified().ok();
    let size = meta.len();
    let mut chunks = Vec::new();
    if size <= MAX_INDEXED.min(MAX_FILE) {
        let bytes = crate::tools::read_open_file(&file, MAX_INDEXED.min(MAX_FILE)).ok()?;
        if !crate::tools::is_binary(&bytes) {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            let mut tok = Tokenizer::default();
            for (s, e, sym) in chunk_lines(path, &text) {
                let mut counts: HashMap<String, u16> = HashMap::new();
                let len: usize = lines[s..=e].iter().map(|l| tok.count(l, &mut counts)).sum();
                chunks.push((s, e, sym, counts.into_iter().collect(), len));
            }
        }
    }
    Some(Parsed { path: path.to_string(), mtime, size, chunks })
}

impl Index {
    fn id(&mut self, term: &str) -> u32 {
        if let Some(&id) = self.ids.get(term) {
            return id;
        }
        let id = self.df.len() as u32;
        self.ids.insert(term.to_string(), id);
        self.df.push(0);
        id
    }

    fn remove(&mut self, path: &str) {
        if let Some(f) = self.files.remove(path) {
            for c in &f.chunks {
                for (t, _) in &c.terms {
                    self.df[*t as usize] -= 1;
                }
                self.chunks -= 1;
                self.total_len -= u64::from(c.len);
            }
        }
    }

    fn insert(&mut self, p: Parsed) {
        let mut chunks = Vec::with_capacity(p.chunks.len());
        for (s, e, symbol, words, len) in p.chunks {
            let mut counted: Vec<(u32, u16)> = words.iter().map(|(w, n)| (self.id(w), *n)).collect();
            counted.sort_unstable();
            for (t, _) in &counted {
                self.df[*t as usize] += 1;
            }
            self.chunks += 1;
            self.total_len += len as u64;
            let mut st: Vec<String> = Vec::new();
            if let Some(sym) = &symbol {
                terms(sym, &mut st);
            }
            let symbol_terms = st.iter().map(|w| self.id(w)).collect();
            chunks.push(Chunk { start: s as u32, end: e as u32, symbol, symbol_terms, terms: counted, len: len as u32 });
        }
        let mut pt: Vec<String> = Vec::new();
        terms(&p.path, &mut pt);
        let path_terms = pt.iter().map(|w| self.id(w)).collect();
        self.files.insert(p.path, File { mtime: p.mtime, size: p.size, path_terms, chunks });
    }

    /// Brings the index in line with the workspace; returns how many files were re-read.
    pub fn refresh(&mut self, root: &Path) -> usize {
        let root = crate::snapshot::canonical_root(root);
        let root = root.as_path();
        let Ok(paths) = walk(root, root) else { return 0 };
        let present: HashSet<&String> = paths.iter().collect();
        let gone: Vec<String> = self.files.keys().filter(|p| !present.contains(p)).cloned().collect();
        for p in gone {
            self.remove(&p);
        }
        let stale: Vec<&String> = paths
            .iter()
            .filter(|p| {
                let Some(f) = self.files.get(p.as_str()) else { return true };
                let meta = std::fs::symlink_metadata(root.join(p.as_str())).ok();
                meta.is_none_or(|m| m.len() != f.size || m.modified().ok() != f.mtime)
            })
            .collect();
        let parsed: Vec<Parsed> = stale.par_iter().filter_map(|p| parse(root, p)).collect();
        let n = parsed.len();
        for p in parsed {
            self.remove(&p.path.clone());
            self.insert(p);
        }
        n
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    fn idf(&self, t: u32) -> f32 {
        let n = self.chunks as f32;
        let df = self.df.get(t as usize).copied().unwrap_or(0) as f32;
        ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
    }

    /// Ranked chunks for a query. `scope` keeps paths for which it returns true.
    pub fn search(&self, query: &str, limit: usize, scope: &dyn Fn(&str) -> bool) -> Found {
        // Exact identifiers and quoted phrases are matched literally as well.
        let mut needles: Vec<String> = Vec::new();
        for (i, part) in query.split('"').enumerate() {
            if i % 2 == 1 && !part.trim().is_empty() {
                needles.push(part.trim().to_string());
            }
        }
        for w in query.split(|c: char| c.is_whitespace() || c == '"') {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != ':' && c != '.');
            let identifier =
                w.contains('_') || w.contains("::") || (w.chars().any(char::is_uppercase) && w.chars().any(char::is_lowercase));
            if identifier && w.len() >= 3 && !needles.iter().any(|n| n == w) {
                needles.push(w.to_string());
            }
        }
        let mut words = Vec::new();
        for w in query.split_whitespace() {
            let lower = w.to_lowercase();
            if !STOP.contains(&lower.trim_matches(|c: char| !c.is_alphanumeric())) {
                terms(w, &mut words);
            }
        }
        if words.is_empty() {
            terms(query, &mut words);
        }
        let mut q: Vec<(u32, String)> = Vec::new();
        for w in words {
            if let Some(&id) = self.ids.get(&w)
                && !q.iter().any(|(i, _)| *i == id)
            {
                q.push((id, w));
            }
        }
        let wanted: HashSet<u32> = q.iter().map(|(id, _)| *id).collect();
        let tests = query.to_lowercase().contains("test") || query.to_lowercase().contains("spec");
        let avg = if self.chunks == 0 { 1.0 } else { self.total_len as f32 / self.chunks as f32 };
        let idf: Vec<f32> = q.iter().map(|(t, _)| self.idf(*t)).collect();
        // Each exact identifier as term ids; one the index has never seen cannot match.
        let needle_ids: Vec<Vec<u32>> = needles
            .iter()
            .filter_map(|n| {
                let mut t = Vec::new();
                terms(n, &mut t);
                t.iter().map(|w| self.ids.get(w).copied()).collect::<Option<Vec<u32>>>().filter(|v| !v.is_empty())
            })
            .collect();

        let mut scored: Vec<(f32, &str, &Chunk, f32)> = Vec::new();
        let mut searched = 0;
        for (path, f) in &self.files {
            if !scope(path) {
                continue;
            }
            searched += 1;
            let path_hits = f.path_terms.iter().filter(|t| wanted.contains(*t)).count() as f32;
            let lower_path = path.to_lowercase();
            let noise = ["test", "spec", "vendor", "fixture", "dist/", "build/", "generated", "min.js", ".lock"]
                .iter()
                .any(|n| lower_path.contains(n));
            for c in &f.chunks {
                let mut score = 0.0;
                let mut matched = 0;
                for (k, (t, _)) in q.iter().enumerate() {
                    if let Ok(i) = c.terms.binary_search_by_key(t, |x| x.0) {
                        let tf = f32::from(c.terms[i].1);
                        score += idf[k] * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * c.len as f32 / avg));
                        matched += 1;
                    }
                }
                // Exact identifiers count as matched when all their parts are present.
                let needle_hit =
                    needle_ids.iter().filter(|nt| nt.iter().all(|id| c.terms.binary_search_by_key(id, |x| x.0).is_ok())).count();
                if matched == 0 && needle_hit == 0 && path_hits == 0.0 {
                    continue;
                }
                if !q.is_empty() {
                    let coverage = matched as f32 / q.len() as f32;
                    score *= 0.5 + coverage * coverage;
                }
                score += path_hits * 1.5;
                score += needle_hit as f32 * 4.0;
                if let Some(sym) = &c.symbol {
                    let hits = c.symbol_terms.iter().filter(|t| wanted.contains(*t)).count();
                    score += hits as f32 * 2.5;
                    if needles.iter().any(|n| n == sym || n.rsplit("::").next() == Some(sym.as_str())) {
                        score += 10.0;
                    }
                }
                if noise && !tests {
                    score *= 0.7;
                }
                if score > 0.0 {
                    let coverage = if q.is_empty() { 0.0 } else { matched as f32 / q.len() as f32 };
                    scored.push((score, path.as_str(), c, coverage));
                }
            }
        }
        let order = |a: &(f32, &str, &Chunk, f32), b: &(f32, &str, &Chunk, f32)| {
            b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)).then_with(|| a.2.start.cmp(&b.2.start))
        };
        let keep = limit * 40;
        if scored.len() > keep {
            scored.select_nth_unstable_by(keep, order);
            scored.truncate(keep);
        }
        scored.sort_by(order);
        let mut per_file: HashMap<&str, usize> = HashMap::new();
        let mut hits = Vec::new();
        for (_, path, c, coverage) in scored {
            let n = per_file.entry(path).or_default();
            if *n >= 3 {
                continue;
            }
            *n += 1;
            hits.push(Hit { path: path.to_string(), start: c.start as usize, end: c.end as usize, symbol: c.symbol.clone(), coverage });
            if hits.len() >= limit {
                break;
            }
        }
        let mut definitions = Vec::new();
        if !needles.is_empty() || q.len() == 1 {
            let names: Vec<String> = if needles.is_empty() { vec![query.trim().to_string()] } else { needles.clone() };
            for (path, f) in &self.files {
                if !scope(path) {
                    continue;
                }
                for c in &f.chunks {
                    if let Some(sym) = &c.symbol
                        && names.iter().any(|n| n == sym || n.rsplit("::").next() == Some(sym.as_str()))
                    {
                        definitions.push((sym.clone(), path.clone(), c.start as usize + 1));
                    }
                }
            }
            definitions.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));
            definitions.truncate(10);
        }
        let mut files: Vec<(usize, String)> = self
            .files
            .iter()
            .filter(|(p, _)| scope(p))
            .filter_map(|(p, f)| {
                let hits = f.path_terms.iter().filter(|t| wanted.contains(*t)).count();
                let name = p.rsplit('/').next().unwrap_or(p).to_lowercase();
                let exact = needles.iter().any(|n| name == n.to_lowercase()) || name == query.trim().to_lowercase();
                (exact || (hits > 0 && hits == wanted.len())).then(|| (usize::from(!exact) * 100 + p.len(), p.clone()))
            })
            .collect();
        files.sort();
        Found { hits, definitions, files: files.into_iter().take(8).map(|x| x.1).collect(), searched, terms: q.len() }
    }
}

/// Where a request probably points: up to three places whose chunk holds every term of a request
/// of two terms or more. `None` when nothing matches that well, or the index is busy being built.
pub fn hint(root: &Path, request: &str) -> Option<Vec<String>> {
    let index = shared(root);
    let ix = index.try_lock().ok()?;
    if ix.files.is_empty() {
        return None;
    }
    let found = ix.search(request, 8, &|_| true);
    if found.terms < 2 {
        return None;
    }
    let strong: Vec<String> = found
        .hits
        .iter()
        .filter(|h| h.coverage >= 0.999)
        .take(3)
        .map(|h| match &h.symbol {
            Some(s) => format!("{}:{} ({s})", h.path, h.start + 1),
            None => format!("{}:{}", h.path, h.start + 1),
        })
        .collect();
    (!strong.is_empty()).then_some(strong)
}

/// Waits up to `patience` for the index lock, so a first prompt can use an index still being built
/// without hanging on a large one.
fn ready(index: &Mutex<Index>, patience: std::time::Duration) -> Option<std::sync::MutexGuard<'_, Index>> {
    let start = std::time::Instant::now();
    loop {
        if let Ok(ix) = index.try_lock() {
            return (!ix.files.is_empty()).then_some(ix);
        }
        if start.elapsed() >= patience {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Names too generic to tell a reader where anything is.
const GENERIC: &[&str] = &[
    "new", "run", "main", "get", "set", "init", "test", "default", "from", "into", "fmt", "drop", "clone", "len", "is_empty", "build",
    "start", "stop", "load", "save", "read", "write", "open", "close", "next", "call", "handle", "update", "render", "string", "vec",
    "option", "result", "box", "self", "mut", "spec", "title", "effect", "push", "parse", "text", "name", "path", "list", "remove", "add",
    "find", "send", "lines", "str", "tests", "note",
];

/// A map of the workspace for the start of a task: the files whose declarations the rest of the
/// code mentions most, each with those declarations, in at most `budget` characters.
pub fn map(root: &Path, budget: usize) -> Option<String> {
    let index = shared(root);
    let ix = ready(&index, std::time::Duration::from_millis(1500))?;
    ix.map(budget)
}

/// Test files that mention what changed, from the shared index if it is free right now.
pub fn tests_for(root: &Path, changed: &[String]) -> Vec<String> {
    let index = shared(root);
    let Ok(ix) = index.try_lock() else { return Vec::new() };
    ix.tests_for(changed)
}

impl Index {
    pub fn map(&self, budget: usize) -> Option<String> {
        let ix = self;
        // Per file: its weight, its path, and its declarations with how often they are mentioned.
        type Entry<'a> = (u64, &'a String, Vec<(u32, &'a str)>);
        let mut files: Vec<Entry> = Vec::new();
        for (path, f) in &ix.files {
            let ext = path.rsplit('.').next().unwrap_or("");
            if matches!(ext, "md" | "mdx" | "txt" | "json" | "lock" | "toml" | "yaml" | "yml") {
                continue;
            }
            let mut syms: Vec<(u32, &str)> = Vec::new();
            let all = ix.chunks.max(1);
            for c in &f.chunks {
                let Some(sym) = c.symbol.as_deref().filter(|s| !s.ends_with("(cont.)") && s.len() > 2) else { continue };
                let lower = sym.to_ascii_lowercase();
                if syms.iter().any(|(_, s)| *s == sym) || GENERIC.contains(&lower.as_str()) || lower == "tests" || lower.starts_with("test")
                {
                    continue;
                }
                // How many chunks mention the name: its first term is the whole identifier.
                let mut t = Vec::new();
                terms(sym, &mut t);
                let Some(df) = t.first().and_then(|w| ix.ids.get(w)).map(|id| ix.df[*id as usize]) else { continue };
                let refs = df.saturating_sub(1);
                // A plain word found all over the code says little about where something lives;
                // a compound identifier is specific.
                let score = if t.len() > 1 {
                    refs * 2
                } else if df as usize * 50 > all {
                    refs / 10
                } else {
                    refs
                };
                if score > 0 {
                    syms.push((score, sym));
                }
            }
            if syms.is_empty() {
                continue;
            }
            syms.sort_by_key(|s| std::cmp::Reverse(s.0));
            let lower = path.to_lowercase();
            let noise = ["test", "spec", "vendor", "fixture", "example", "bench"].iter().any(|n| lower.contains(n));
            let weight: u64 = syms.iter().take(6).map(|s| u64::from(s.0) + 1).sum::<u64>() / if noise { 3 } else { 1 };
            files.push((weight, path, syms));
        }
        if files.is_empty() {
            return None;
        }
        files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        let total = ix.files.len();
        let mut out = String::new();
        let mut listed = 0;
        for (_, path, syms) in &files {
            let names: Vec<&str> = syms.iter().take(8).map(|s| s.1).collect();
            let line = format!("{path}: {}\n", names.join(", "));
            if out.len() + line.len() > budget {
                break;
            }
            out.push_str(&line);
            listed += 1;
        }
        if listed < files.len() {
            out.push_str(&format!(
                "… {} more source files; {total} files in all. Use `search` to find anything else.\n",
                files.len() - listed
            ));
        }
        Some(out)
    }

    /// Test files that mention what changed: the changed files' module names and declarations.
    pub fn tests_for(&self, changed: &[String]) -> Vec<String> {
        let ix = self;
        let is_test = |p: &str| {
            let l = p.to_lowercase();
            l.split('/').any(|seg| seg == "tests" || seg == "test" || seg == "__tests__" || seg == "spec")
                || l.rsplit('/')
                    .next()
                    .is_some_and(|f| f.starts_with("test_") || f.contains("_test.") || f.contains(".test.") || f.contains(".spec."))
        };
        let mut names: Vec<u32> = Vec::new();
        for path in changed.iter().filter(|p| !is_test(p)) {
            let stem = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or("");
            let mut t = Vec::new();
            if stem.len() >= 3 && !matches!(stem, "mod" | "lib" | "main" | "index" | "__init__") {
                terms(stem, &mut t);
            }
            if let Some(f) = ix.files.get(path.as_str()) {
                for c in &f.chunks {
                    if let Some(sym) = c.symbol.as_deref().filter(|s| s.len() > 3 && !GENERIC.contains(&s.to_ascii_lowercase().as_str())) {
                        terms(sym, &mut t);
                    }
                }
            }
            // The whole identifier is the specific part; its pieces would match everything.
            names.extend(t.iter().filter(|w| w.len() >= 4).filter_map(|w| ix.ids.get(w)).copied());
        }
        names.sort_unstable();
        names.dedup();
        if names.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(usize, &String)> = ix
            .files
            .iter()
            .filter(|(p, _)| is_test(p) && !changed.contains(p))
            .filter_map(|(p, f)| {
                let n = names.iter().filter(|id| f.chunks.iter().any(|c| c.terms.binary_search_by_key(*id, |x| x.0).is_ok())).count();
                (n > 0).then_some((n, p))
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        hits.into_iter().take(5).map(|(_, p)| p.clone()).collect()
    }
}

/// Lines of a chunk worth showing for the query: those with the most query terms, with one line of
/// context, at most `max` lines.
pub fn best_lines(lines: &[&str], start: usize, end: usize, query: &str, max: usize) -> Vec<usize> {
    let mut want = Vec::new();
    for w in query.split_whitespace() {
        if !STOP.contains(&w.to_lowercase().as_str()) {
            terms(w, &mut want);
        }
    }
    let want: HashSet<String> = want.into_iter().collect();
    let needles: Vec<String> =
        query.split(|c: char| c.is_whitespace() || c == '"').filter(|w| w.len() >= 3).map(str::to_lowercase).collect();
    let end = end.min(lines.len().saturating_sub(1));
    let mut rated: Vec<(usize, usize)> = (start..=end)
        .map(|i| {
            let mut t = Vec::new();
            terms(lines[i], &mut t);
            let mut seen = HashSet::new();
            let mut s = t.into_iter().filter(|w| want.contains(w) && seen.insert(w.clone())).count() * 2;
            let lower = lines[i].to_lowercase();
            s += needles.iter().filter(|n| lower.contains(n.as_str())).count();
            (s, i)
        })
        .filter(|(s, _)| *s > 0)
        .collect();
    rated.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut shown: Vec<usize> = Vec::new();
    // The declaration line itself anchors the snippet.
    shown.push(start);
    for (_, i) in rated {
        for j in [i.saturating_sub(1), i, i + 1] {
            if j >= start && j <= end && !shown.contains(&j) {
                shown.push(j);
            }
        }
        if shown.len() >= max {
            break;
        }
    }
    shown.truncate(max);
    shown.sort_unstable();
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms_of(s: &str) -> Vec<String> {
        let mut t = Vec::new();
        terms(s, &mut t);
        t
    }

    #[test]
    fn identifiers_split_and_words_stem() {
        let t = terms_of("parseHTTPResponse save_session");
        for w in ["parsehttpresponse", "pars", "http", "respons", "save_session", "sav", "session"] {
            assert!(t.contains(&w.to_string()), "{w} missing from {t:?}");
        }
        assert_eq!(stem("saving"), stem("saved"));
        assert_eq!(stem("sessions"), stem("session"));
        assert_eq!(stem("running"), "run");
        assert!(terms_of("保存会话").contains(&"会话".to_string()));
    }

    #[test]
    fn declarations_name_themselves() {
        assert_eq!(symbol_name("pub fn save(&self) -> Result<()> {").as_deref(), Some("save"));
        assert_eq!(symbol_name("impl<T: Clone> Display for Wrapper<T> {").as_deref(), Some("Wrapper"));
        assert_eq!(symbol_name("export const load = async (x) => {").as_deref(), Some("load"));
        assert_eq!(symbol_name("func (s *Server) Start(ctx context.Context) error {").as_deref(), Some("Start"));
        assert_eq!(symbol_name("class Store(Base):").as_deref(), Some("Store"));
        assert_eq!(symbol_name("type Config struct {").as_deref(), Some("Config"));
        assert_eq!(symbol_name("## Install").as_deref(), Some("Install"));
    }

    #[test]
    fn ranks_the_defining_chunk_first() {
        let dir = tempfile::tempdir().unwrap();
        let w = |p: &str, s: &str| {
            let path = dir.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, s).unwrap();
        };
        w(
            "src/session.rs",
            "use std::fs;\n\npub fn save_session(s: &Session) {\n    fs::write(path(s), encode(s));\n}\n\npub fn load(p: &str) {}\n",
        );
        w("src/ui.rs", "fn draw() {\n    // the session is saved elsewhere\n}\n");
        w("tests/session_test.rs", "fn saves_session() { save_session(&x); }\n");
        w("README.md", "# Sessions\n\nSessions are saved under the data directory.\n");
        let mut ix = Index::default();
        assert_eq!(ix.refresh(dir.path()), 4);
        let found = ix.search("where is the session saved", 5, &|_| true);
        assert_eq!(found.hits[0].path, "src/session.rs", "{:?}", found.hits.iter().map(|h| &h.path).collect::<Vec<_>>());
        assert_eq!(found.hits[0].symbol.as_deref(), Some("save_session"));
        let exact = ix.search("save_session", 5, &|_| true);
        assert_eq!(exact.definitions, [("save_session".to_string(), "src/session.rs".to_string(), 3)]);
        assert_eq!(ix.refresh(dir.path()), 0, "unchanged files are not re-read");
        std::fs::remove_file(dir.path().join("src/ui.rs")).unwrap();
        w("src/session.rs", "pub fn store_session() {}\n");
        assert_eq!(ix.refresh(dir.path()), 1);
        assert_eq!(ix.len(), 3);
        let gone = ix.search("save_session", 5, &|_| true);
        assert!(gone.definitions.is_empty());
        let scoped = ix.search("session", 5, &|p| p.starts_with("tests/"));
        assert!(scoped.hits.iter().all(|h| h.path.starts_with("tests/")));
        w("src/app.rs", "fn go() { store_session(); }\n");
        ix.refresh(dir.path());
        let m = ix.map(2000).unwrap_or_default();
        assert!(m.starts_with("src/session.rs: store_session"), "a declaration other code calls is on the map: {m}");
        assert!(!m.contains("src/app.rs"), "one nothing calls is not: {m}");
        assert_eq!(ix.tests_for(&["src/session.rs".to_string()]), ["tests/session_test.rs"]);
        let lines: Vec<&str> = "fn a() {\n  x\n  save the session\n  y\n}".lines().collect();
        assert_eq!(best_lines(&lines, 0, 4, "session saved", 4), [0, 1, 2, 3]);
    }
}

#[cfg(test)]
mod bench {
    /// `EVIQ_BENCH_DIR=/path cargo test --release index::bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn index_and_query_a_real_tree() {
        let Ok(dir) = std::env::var("EVIQ_BENCH_DIR") else { return };
        let root = std::path::Path::new(&dir);
        let t = std::time::Instant::now();
        let mut ix = super::Index::default();
        let n = ix.refresh(root);
        println!("indexed {n} files, {} chunks, {} terms in {:?}", ix.chunks, ix.ids.len(), t.elapsed());
        let t = std::time::Instant::now();
        let again = ix.refresh(root);
        println!("refresh with no changes: {again} re-read in {:?}", t.elapsed());
        if std::env::var_os("EVIQ_BENCH_MAP").is_some() {
            println!("{}", ix.map(3_500).unwrap_or_default());
        }
        for q in std::env::var("EVIQ_BENCH_QUERIES").unwrap_or_default().split('|').filter(|q| !q.is_empty()) {
            let t = std::time::Instant::now();
            let f = ix.search(q, 5, &|_| true);
            println!("\n{q:?} in {:?}", t.elapsed());
            for d in &f.definitions {
                println!("  def {} {}:{}", d.0, d.1, d.2);
            }
            for h in &f.hits {
                println!("  {}:{} {}", h.path, h.start + 1, h.symbol.as_deref().unwrap_or(""));
            }
        }
    }
}
