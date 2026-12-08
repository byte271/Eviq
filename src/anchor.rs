//! Anchored line addressing.
//!
//! Every line is shown to the model as `LINE:TAG|text`, where `TAG` is three hex digits of the
//! line's hash. Edits name the anchors they target, so an edit against a stale view is rejected
//! with the current lines instead of landing in the wrong place.

use std::fmt::Write;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;

pub fn tag(line: &str) -> String {
    let h = blake3::hash(line.trim_end_matches('\r').as_bytes());
    let b = h.as_bytes();
    format!("{:03x}", (u16::from(b[0]) << 4) | u16::from(b[1] >> 4))
}

/// Renders `lines` (1-based numbering starting at `first`) in anchored form.
pub fn render<'a>(first: usize, lines: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (i, line) in lines.into_iter().enumerate() {
        let line = line.trim_end_matches('\r');
        let _ = writeln!(out, "{}:{}|{}", first + i, tag(line), line);
    }
    out
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Op {
    /// Replace the inclusive line range `[from, to]`; empty `text` deletes it.
    Replace { range: [String; 2], text: String },
    /// Insert `text` after the anchored line, or at the top of the file for `"0"`.
    Insert { after: String, text: String },
    /// Replace an exact substring, which must be unique unless `all` is set.
    Exact {
        old: String,
        new: String,
        #[serde(default)]
        all: bool,
    },
}

pub struct Applied {
    pub text: String,
    /// 1-based inclusive line spans of the new text that were touched, for echoing back.
    pub touched: Vec<(usize, usize)>,
    /// Likely mistakes in otherwise valid edits, reported to the model.
    pub warnings: Vec<String>,
}

/// A range replacement that adds lines resembling the lines right after the range usually meant to
/// cover those lines too; left alone, the old versions survive as duplicates.
fn overrun(text: &str, lines: &[Line], a: usize, b: usize, with: &str) -> Option<String> {
    let new: Vec<&str> = with.lines().collect();
    let extra = new.len().checked_sub(b - a + 1).filter(|&e| e > 0 && b + e <= lines.len())?;
    let similar = (0..extra).all(|k| {
        let (mine, theirs) = (new[b - a + 1 + k].trim(), text[lines[b + k].start..lines[b + k].end].trim());
        !theirs.is_empty() && similar::TextDiff::from_chars(mine, theirs).ratio() >= 0.6
    });
    similar.then(|| {
        format!(
            "Warning: your replacement of lines {a}-{b} ends with {extra} line(s) resembling lines {}-{} that follow it, \
             which are still in the file. If you meant to replace them, edit again with a range ending at line {}.",
            b + 1,
            b + extra,
            b + extra
        )
    })
}

struct Line {
    start: usize,
    end: usize,
    next: usize,
}

struct Splice {
    start: usize,
    end: usize,
    with: String,
}

fn index(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let (end, next) = match text[start..].find('\n') {
            Some(i) if text[..start + i].ends_with('\r') => (start + i - 1, start + i + 1),
            Some(i) => (start + i, start + i + 1),
            None => (text.len(), text.len()),
        };
        lines.push(Line { start, end, next });
        start = next;
    }
    lines
}

fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn normalize(text: &str, eol: &str) -> String {
    let lf = text.replace("\r\n", "\n");
    if eol == "\n" { lf } else { lf.replace('\n', eol) }
}

fn plain_context(text: &str, lines: &[Line], around: usize) -> String {
    let lo = around.saturating_sub(4).max(1);
    let hi = (around + 4).min(lines.len());
    if lines.is_empty() || lo > hi {
        return "(file is empty)\n".into();
    }
    let mut out = String::new();
    for line in &lines[lo - 1..hi] {
        out.push_str(&text[line.start..line.end]);
        out.push('\n');
    }
    out
}

fn nearest_plain_context(text: &str, lines: &[Line], old: &str) -> String {
    let needle = old.lines().map(str::trim).filter(|l| l.len() >= 3).max_by_key(|l| l.len()).unwrap_or_else(|| old.trim());
    if needle.is_empty() {
        return plain_context(text, lines, 1);
    }
    let mut best = (1, 0.0f32);
    for (i, line) in lines.iter().enumerate() {
        let current = &text[line.start..line.end];
        let ratio = similar::TextDiff::from_chars(needle, current.trim()).ratio();
        if ratio > best.1 {
            best = (i + 1, ratio);
        }
    }
    plain_context(text, lines, best.0)
}

fn context(text: &str, lines: &[Line], around: usize) -> String {
    let lo = around.saturating_sub(4).max(1);
    let hi = (around + 4).min(lines.len());
    if lines.is_empty() || lo > hi {
        return "(file is empty)\n".into();
    }
    render(lo, lines[lo - 1..hi].iter().map(|l| &text[l.start..l.end]))
}

fn partial_candidates(text: &str, lines: &[Line], anchor: &str) -> Option<Vec<usize>> {
    if anchor.split_once(':').is_some_and(|(num, _)| num.trim().parse::<usize>().is_ok()) {
        return None;
    }
    let (ident, shown) = anchor.trim().split_once('|')?;
    let ident = ident.trim();
    let shown = shown.trim();
    let tag_matches: Vec<usize> =
        lines.iter().enumerate().filter_map(|(i, l)| (tag(&text[l.start..l.end]) == ident).then_some(i + 1)).collect();
    let mut matches = Vec::new();
    match tag_matches.as_slice() {
        [n] => {
            if !shown.is_empty() && text[lines[*n - 1].start..lines[*n - 1].end].trim() == shown {
                matches.push(*n);
            }
        }
        many if many.len() > 1 => matches
            .extend(many.iter().copied().filter(|n| !shown.is_empty() && text[lines[*n - 1].start..lines[*n - 1].end].trim() == shown)),
        _ => {}
    }
    if matches.is_empty()
        && tag_matches.is_empty()
        && let Ok(n) = ident.parse::<usize>()
        && n >= 1
        && n <= lines.len()
        && text[lines[n - 1].start..lines[n - 1].end].trim() == shown
    {
        matches.push(n);
    }
    Some(matches)
}

fn resolve_range_bound(text: &str, lines: &[Line], anchor: &str, other: usize, start: bool, original: anyhow::Error) -> Result<usize> {
    let candidates = partial_candidates(text, lines, anchor).unwrap_or_default();
    let valid: Vec<usize> = candidates.into_iter().filter(|n| if start { *n <= other } else { *n >= other }).collect();
    if valid.len() == 1 { Ok(valid[0]) } else { Err(original) }
}

fn resolve(text: &str, lines: &[Line], anchor: &str) -> Result<usize> {
    let anchor = anchor.trim();
    let full = anchor.split_once(':').filter(|(num, _)| num.trim().parse::<usize>().is_ok());
    let Some((num, want)) = full else {
        // A copied line number plus visible text (`12|text`) is a safe partial form. A bare
        // tag is not sufficient by itself because repeated identical lines have repeated tags;
        // range resolution may still use the opposite endpoint to disambiguate it.
        if let Some(matches) = partial_candidates(text, lines, anchor) {
            match matches.as_slice() {
                // A matching tag plus exact visible text is a strong compact-model recovery
                // signal when it identifies one line. Repeated lines stay ambiguous here and
                // can still be disambiguated by the opposite endpoint of a range.
                [n] => return Ok(*n),
                [] => bail!("partial anchor {anchor:?} does not match the current file; copy the full LINE:TAG anchor"),
                _ => bail!("partial anchor {anchor:?} is ambiguous; copy the full LINE:TAG anchor"),
            }
        }
        bail!("partial anchor {anchor:?} is incomplete; copy the full LINE:TAG anchor");
    };
    let n: usize = num.trim().parse().map_err(|_| anyhow!("anchor {anchor:?} has no line number"))?;
    let want = want.split('|').next().unwrap_or("").trim();
    if n == 0 || n > lines.len() {
        bail!("anchor {anchor} is past the end of the file ({} lines)", lines.len());
    }
    let line = &text[lines[n - 1].start..lines[n - 1].end];
    let have = tag(line);
    if have != want {
        bail!(
            "anchor {anchor} is stale: line {n} is now {n}:{have}. Prefer exact old/new text, or copy these fresh anchors exactly. Current lines:\n{}",
            context(text, lines, n)
        );
    }
    Ok(n)
}

fn indent_width(line: &str) -> usize {
    line.as_bytes().iter().take_while(|b| matches!(b, b' ' | b'\t')).count()
}

fn split_lines_exact(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

fn reindent_flexible_new(old: &str, new: &str, actual_first: &str) -> String {
    let old_lines = split_lines_exact(old);
    let Some(first) = old_lines.iter().find(|l| !l.trim().is_empty()) else { return new.to_string() };
    let model = indent_width(first);
    let actual = indent_width(actual_first);
    if model == actual {
        return new.to_string();
    }
    let model_prefix = &first[..model];
    let actual_prefix = &actual_first[..actual];
    let strip = model_prefix.starts_with(actual_prefix).then(|| &model_prefix[actual_prefix.len()..]).filter(|s| !s.is_empty());
    let add = actual_prefix.starts_with(model_prefix).then(|| &actual_prefix[model_prefix.len()..]).filter(|s| !s.is_empty());
    if strip.is_none() && add.is_none() {
        return new.to_string();
    }
    if add.is_some() && new.lines().find(|l| !l.trim().is_empty()).is_some_and(|l| l.starts_with(actual_prefix)) {
        return new.to_string();
    }
    let mut out = String::with_capacity(new.len());
    for part in new.split_inclusive('\n') {
        let (body, ending) = part.strip_suffix('\n').map_or((part, ""), |body| (body, "\n"));
        let adjusted = if let Some(excess) = strip {
            body.strip_prefix(excess).unwrap_or(body).to_string()
        } else if let Some(missing) = add {
            if body.trim().is_empty() { body.to_string() } else { format!("{missing}{body}") }
        } else {
            body.to_string()
        };
        out.push_str(&adjusted);
        out.push_str(ending);
    }
    out
}

/// An exact hit can still be indentation-hostile when the model omitted the leading spaces
/// of a whole line: replacing that byte range verbatim puts continuation lines at column zero.
/// Detect that line-aligned case and rewrite the whole line with indentation restored.
fn line_content_hit(text: &str, lines: &[Line], hit: usize, old: &str, new: &str) -> Option<Splice> {
    let idx = lines.iter().position(|l| hit >= l.start && hit <= l.end)?;
    let line = &lines[idx];
    if !text[line.start..hit].chars().all(|c| matches!(c, ' ' | '\t')) {
        return None;
    }
    let hit_end = hit + old.len();
    let end = if hit_end == line.end {
        line.end
    } else if hit_end == line.next && old.ends_with('\n') {
        line.next
    } else {
        return None;
    };
    let actual_first = &text[line.start..line.end];
    Some(Splice { start: line.start, end, with: reindent_flexible_new(old, new, actual_first) })
}

/// Finds a unique line-aligned match when only indentation or trailing whitespace differs.
/// Small models often copy the right text with two spaces too many; rejecting that forever
/// teaches nothing, while a unique line-wise match is still unambiguous.
fn definition_key(line: &str) -> Option<String> {
    let t = line.trim();
    let mut words = t.split_whitespace().peekable();
    while matches!(words.peek(), Some(&"pub") | Some(&"pub(crate)") | Some(&"async") | Some(&"static")) {
        words.next();
    }
    if matches!(words.peek(), Some(&"def") | Some(&"fn") | Some(&"class") | Some(&"function")) {
        let mut key = words.take(3).collect::<Vec<_>>().join(" ");
        if let Some(i) = key.find('(') {
            key.truncate(i);
        }
        if let Some(i) = key.find(':') {
            key.truncate(i);
        }
        return Some(key);
    }
    None
}

fn uncommented(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let body = t.strip_prefix('#').or_else(|| t.strip_prefix("//"))?;
    Some(body.trim_start())
}

fn only_comments_out(old: &str, new: &str) -> bool {
    let old_lines: Vec<&str> = old.lines().filter(|l| !l.trim().is_empty()).collect();
    let new_lines: Vec<&str> = new.lines().filter(|l| !l.trim().is_empty()).collect();
    !old_lines.is_empty()
        && old_lines.len() == new_lines.len()
        && old_lines.iter().zip(new_lines).all(|(o, n)| uncommented(n) == Some(o.trim_start()))
}

/// Small models often "fix" a function by pasting a second copy beside the original. That is
/// almost never intentional in an exact replacement; reject it before the file is corrupted.
fn duplicate_definition(text: &str, hit: usize, old: &str, new: &str) -> Option<String> {
    let count = |s: &str| {
        let mut counts = std::collections::HashMap::new();
        for key in s.lines().filter_map(definition_key) {
            *counts.entry(key).or_insert(0usize) += 1;
        }
        counts
    };
    let (old_counts, new_counts) = (count(old), count(new));
    for (key, n) in &new_counts {
        if *n > 1 && *n > old_counts.get(key).copied().unwrap_or(0) {
            return Some(key.clone());
        }
    }
    let outside = format!("{}{}", &text[..hit], &text[hit + old.len()..]);
    let outside_counts = count(&outside);
    new_counts.iter().find_map(|(key, _)| (!old_counts.contains_key(key) && outside_counts.contains_key(key)).then(|| key.clone()))
}

fn line_sequence_matches(text: &str, lines: &[Line], old: &str) -> usize {
    let old_lines = split_lines_exact(old);
    if old_lines.is_empty() || old_lines.len() > lines.len() || old_lines.iter().all(|l| l.trim().is_empty()) {
        return 0;
    }
    let width = old_lines.len();
    (0..=lines.len() - width)
        .filter(|start| {
            old_lines.iter().enumerate().all(|(off, want)| {
                let line = &lines[start + off];
                text[line.start..line.end].trim() == want.trim()
            })
        })
        .count()
}

fn flexible_line_hit(text: &str, lines: &[Line], old: &str, new: &str) -> Option<(Splice, String)> {
    let old_lines = split_lines_exact(old);
    if old_lines.is_empty() || old_lines.len() > lines.len() || old_lines.iter().all(|l| l.trim().is_empty()) {
        return None;
    }
    let width = old_lines.len();
    let mut hits = Vec::new();
    for start in 0..=lines.len() - width {
        let matches = old_lines.iter().enumerate().all(|(off, want)| {
            let line = &lines[start + off];
            text[line.start..line.end].trim() == want.trim()
        });
        if matches {
            hits.push(start);
        }
    }
    if hits.len() != 1 {
        return None;
    }
    let start_line = hits[0];
    let first = &lines[start_line];
    let last = &lines[start_line + width - 1];
    let end = if old.ends_with('\n') { last.next } else { last.end };
    let actual_first = &text[first.start..first.end];
    let with = reindent_flexible_new(old, new, actual_first);
    Some((
        Splice { start: first.start, end, with },
        "Note: matched `old` despite indentation/trailing-whitespace differences; check the exact replacement.".to_string(),
    ))
}

/// Select the effective exact-match text for a copied edit. Literal file content always wins;
/// display prefixes are removed only when the unprefixed literal form is absent.
pub(crate) fn canonical_exact_old<'a>(text: &str, old: &'a str) -> std::borrow::Cow<'a, str> {
    if text.contains(old) || line_sequence_matches(text, &index(text), old) > 0 {
        return std::borrow::Cow::Borrowed(old);
    }
    let stripped = strip_display_prefixes(old);
    if stripped != old { std::borrow::Cow::Owned(stripped) } else { std::borrow::Cow::Borrowed(old) }
}

fn resolve_range(text: &str, lines: &[Line], range: &[String; 2]) -> Result<(usize, usize)> {
    let [from, to] = range;
    match (resolve(text, lines, from), resolve(text, lines, to)) {
        (Ok(a), Ok(b)) => Ok((a, b)),
        (Ok(a), Err(berr)) => Ok((a, resolve_range_bound(text, lines, to, a, false, berr)?)),
        (Err(aerr), Ok(b)) => Ok((resolve_range_bound(text, lines, from, b, true, aerr)?, b)),
        (Err(aerr), Err(_)) => Err(aerr),
    }
}

/// The exact inclusive text addressed by an anchored range, using the same freshness checks as edit.
pub(crate) fn range_text(text: &str, range: &[String; 2]) -> Result<String> {
    let lines = index(text);
    let (a, b) = resolve_range(text, &lines, range)?;
    if b < a {
        anyhow::bail!("range {}..{} is reversed", range[0], range[1]);
    }
    Ok(text[lines[a - 1].start..lines[b - 1].next].to_string())
}

/// Applies all operations atomically against the *original* text.
pub fn apply(text: &str, ops: &[Op]) -> Result<Applied> {
    let lines = index(text);
    let eol = eol(text);
    let mut splices = Vec::with_capacity(ops.len());
    let mut warnings = Vec::new();
    for op in ops {
        match op {
            Op::Replace { range: [from, to], text: with } => {
                let (a, b) = resolve_range(text, &lines, &[from.clone(), to.clone()])?;
                if b < a {
                    bail!("range {from}..{to} is reversed");
                }
                warnings.extend(overrun(text, &lines, a, b, with));
                let last = &lines[b - 1];
                let ends_with_eol = last.next > last.end;
                let mut with = normalize(with, eol);
                // Compact native tool calls often lose leading whitespace inside JSON strings.
                // For a one-line range replacement, the indentation of the addressed line is the
                // only unambiguous local indentation; restore it rather than manufacturing a
                // top-level line inside a block.
                if a == b {
                    let original = &text[lines[a - 1].start..lines[a - 1].end];
                    let indent_len = indent_width(original);
                    let parts: Vec<&str> = with.lines().collect();
                    if indent_len > 0
                        && parts.len() == 1
                        && !parts[0].trim().is_empty()
                        && indent_width(parts[0]) == 0
                        && !matches!(parts[0].trim_start().chars().next(), Some('}' | ')' | ']'))
                    {
                        let indent = original[..indent_len].to_string();
                        with = format!("{indent}{with}");
                        warnings.push(format!("Note: restored indentation from anchored line {a}; check the exact replacement."));
                    }
                }
                if !with.is_empty() && ends_with_eol && !with.ends_with('\n') {
                    with.push_str(eol);
                }
                if with.is_empty() && !ends_with_eol && a > 1 {
                    // Deleting the final lines: also drop the newline that preceded them.
                    splices.push(Splice { start: lines[a - 2].end, end: last.next, with });
                } else {
                    splices.push(Splice { start: lines[a - 1].start, end: last.next, with });
                }
            }
            Op::Insert { after, text: with } => {
                let mut with = normalize(with, eol);
                if after.trim() == "0" {
                    if !with.ends_with('\n') && !text.is_empty() {
                        with.push_str(eol);
                    }
                    splices.push(Splice { start: 0, end: 0, with });
                    continue;
                }
                let n = resolve(text, &lines, after)?;
                let line = &lines[n - 1];
                if line.next == line.end {
                    let body = with.strip_suffix(eol).unwrap_or(&with).to_string();
                    splices.push(Splice { start: line.end, end: line.end, with: format!("{eol}{body}") });
                } else {
                    if !with.ends_with('\n') {
                        with.push_str(eol);
                    }
                    splices.push(Splice { start: line.next, end: line.next, with });
                }
            }
            Op::Exact { old, new, all } => {
                let canonical_old = canonical_exact_old(text, old);
                let old = canonical_old.as_ref();
                if old.is_empty() {
                    bail!("`old` must not be empty; use an insert to add text");
                }
                if !new.is_empty() && old != new && new.contains(old) {
                    let unindented = |s: &str| s.lines().map(str::trim_start).collect::<Vec<_>>().join("\n");
                    if text.contains(new.as_str()) || unindented(text).contains(&unindented(new)) {
                        bail!(
                            "`new` text already exists in the file; this edit appears already applied. Inspect the current file before choosing a different exact edit."
                        );
                    }
                }
                let hits: Vec<usize> = text.match_indices(old).map(|(i, _)| i).collect();
                if only_comments_out(old, new) {
                    bail!("this edit only comments out executable code. Fix the logic instead; do not disable code");
                }
                if hits.len() == 1
                    && !all
                    && let Some(key) = duplicate_definition(text, hits[0], old, new)
                {
                    bail!(
                        "`new` would duplicate existing definition `{key}`. Replace that existing block instead of inserting another copy, or choose a narrower exact edit."
                    );
                }
                match (hits.len(), all) {
                    (0, _) => {
                        if let Some((splice, warning)) = flexible_line_hit(text, &lines, old, new) {
                            warnings.push(warning);
                            splices.push(splice);
                        } else {
                            bail!(
                                "`old` text not found. Use exact text from the current file, not stale text. Closest current text:\n{}",
                                nearest_plain_context(text, &lines, old)
                            );
                        }
                    }
                    (n, false) if n > 1 => bail!(
                        "`old` text matches {n} places (lines {}); add context or use anchors",
                        hits.iter().map(|&i| (text[..i].matches('\n').count() + 1).to_string()).collect::<Vec<_>>().join(", ")
                    ),
                    _ => splices.extend(hits.into_iter().map(|i| {
                        line_content_hit(text, &lines, i, old, new).unwrap_or(Splice { start: i, end: i + old.len(), with: new.clone() })
                    })),
                }
            }
        }
    }

    splices.sort_by_key(|s| (s.start, s.end));
    for pair in splices.windows(2) {
        if pair[1].start < pair[0].end {
            bail!("edits overlap; merge them into one range");
        }
    }

    let mut out = String::with_capacity(text.len() + splices.iter().map(|s| s.with.len()).sum::<usize>());
    let mut touched = Vec::new();
    let mut cursor = 0;
    for s in &splices {
        out.push_str(&text[cursor..s.start]);
        let first = out.matches('\n').count() + 1;
        out.push_str(&s.with);
        let last = (out.matches('\n').count() + usize::from(!out.ends_with('\n'))).max(first);
        touched.push((first, last));
        cursor = s.end;
    }
    out.push_str(&text[cursor..]);
    Ok(Applied { text: out, touched, warnings })
}

/// Anchored view of the touched regions of `text` with a little context, merged when close.
pub fn echo(text: &str, touched: &[(usize, usize)]) -> String {
    let all: Vec<&str> = text.lines().collect();
    if all.is_empty() {
        return "(file is now empty)\n".into();
    }
    let mut spans: Vec<(usize, usize)> = touched.iter().map(|&(a, b)| (a.saturating_sub(2).max(1), (b + 2).min(all.len()))).collect();
    spans.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let mut out = String::new();
    for (i, (a, b)) in merged.into_iter().enumerate() {
        if a > b {
            continue;
        }
        if i > 0 {
            out.push_str("…\n");
        }
        out.push_str(&render(a, all[a - 1..b].iter().copied()));
    }
    out
}

/// Removes display anchors (`12:a3f|`) that a model copied into source text. The conversion
/// only triggers when anchored prefixes dominate the block, so ordinary data containing one
/// coincidental line of that shape is left unchanged.
pub fn strip_display_prefixes(text: &str) -> String {
    static PREFIX: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(\s*)\d+:[0-9a-fA-F]{3}\|").unwrap());
    let lines: Vec<&str> = text.lines().collect();
    let nonempty = lines.iter().filter(|l| !l.trim().is_empty()).count();
    let anchored = lines.iter().filter(|l| PREFIX.is_match(l)).count();
    if anchored == 0 || (anchored < 2 && anchored < nonempty) || anchored * 2 < nonempty {
        return text.to_string();
    }
    let mut out: Vec<String> = lines.iter().map(|line| PREFIX.replace(line, "").into_owned()).collect();
    if text.ends_with('\n') {
        out.push(String::new());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {

    #[test]
    fn partial_tag_anchor_resolves_only_with_matching_content() {
        let text = "def f():\n    return 1\n";
        let lines = index(text);
        let line = "    return 1";
        let partial = format!("{}|{}", tag(line), line);
        assert_eq!(resolve(text, &lines, &partial).unwrap(), 2);
        assert!(resolve(text, &lines, &format!("{}|wrong", tag(line))).is_err());
    }

    #[test]
    fn warns_when_a_replacement_overruns_its_range() {
        let text = "def add(a, b):\n    return a - b\n\nx = 1\n";
        let a1 = format!("1:{}", tag("def add(a, b):"));
        let op = |range: [String; 2], text: &str| Op::Replace { range, text: text.into() };
        let short = apply(text, &[op([a1.clone(), a1.clone()], "def add(a, b):\n    return a + b")]).unwrap();
        assert_eq!(short.warnings.len(), 1, "{:?}", short.warnings);
        assert!(short.warnings[0].contains("range ending at line 2"));
        let a2 = format!("2:{}", tag("    return a - b"));
        let full = apply(text, &[op([a1.clone(), a2], "def add(a, b):\n    return a + b")]).unwrap();
        assert!(full.warnings.is_empty());
        let grow = apply(text, &[op([a1.clone(), a1], "def add(a, b):\n    \"\"\"Sum.\"\"\"")]).unwrap();
        assert!(grow.warnings.is_empty(), "genuinely new lines are fine");
    }

    use super::*;

    fn a(text: &str, n: usize) -> String {
        format!("{n}:{}", tag(text.lines().nth(n - 1).unwrap()))
    }

    const SRC: &str = "fn main() {\n    one();\n    two();\n}\n";

    #[test]
    fn replace_insert_delete() {
        let ops = vec![
            Op::Replace { range: [a(SRC, 2), a(SRC, 2)], text: "    uno();".into() },
            Op::Insert { after: a(SRC, 3), text: "    three();\n".into() },
        ];
        let r = apply(SRC, &ops).unwrap();
        assert_eq!(r.text, "fn main() {\n    uno();\n    two();\n    three();\n}\n");
        let del = apply(SRC, &[Op::Replace { range: [a(SRC, 2), a(SRC, 3)], text: String::new() }]).unwrap();
        assert_eq!(del.text, "fn main() {\n}\n");
        let top = apply(SRC, &[Op::Insert { after: "0".into(), text: "// head".into() }]).unwrap();
        assert!(top.text.starts_with("// head\nfn main"));
    }

    #[test]
    fn single_line_range_replacement_restores_lost_indentation() {
        let r =
            apply(SRC, &[Op::Replace { range: [format!("{}|", a(SRC, 2)), format!("{}|", a(SRC, 2))], text: "uno();".into() }]).unwrap();
        assert!(r.text.contains("\n    uno();\n"), "{}", r.text);
        assert!(r.warnings.iter().any(|w| w.contains("restored indentation")), "{:?}", r.warnings);
    }

    #[test]
    fn stale_anchor_is_rejected_with_fresh_view() {
        let err = apply(SRC, &[Op::Replace { range: ["2:000".into(), "2:000".into()], text: "x".into() }]).err().unwrap().to_string();
        let fresh = if tag("    one();") == "000" { "unreachable" } else { "is stale" };
        assert!(err.contains(fresh), "{err}");
        assert!(err.contains(&a(SRC, 2)), "{err}");
    }

    #[test]
    fn preserves_crlf_and_missing_final_newline() {
        let src = "a\r\nb\r\nc";
        let r = apply(src, &[Op::Replace { range: [a(src, 2), a(src, 2)], text: "B\nB2".into() }]).unwrap();
        assert_eq!(r.text, "a\r\nB\r\nB2\r\nc");
        let r = apply(src, &[Op::Insert { after: a(src, 3), text: "d\n".into() }]).unwrap();
        assert_eq!(r.text, "a\r\nb\r\nc\r\nd");
        let r = apply(src, &[Op::Replace { range: [a(src, 3), a(src, 3)], text: String::new() }]).unwrap();
        assert_eq!(r.text, "a\r\nb");
    }

    #[test]
    fn exact_requires_uniqueness_and_overlaps_fail() {
        let src = "x = 1\nx = 1\n";
        assert!(apply(src, &[Op::Exact { old: "x = 1".into(), new: "y".into(), all: false }]).is_err());
        let r = apply(src, &[Op::Exact { old: "x = 1".into(), new: "y".into(), all: true }]).unwrap();
        assert_eq!(r.text, "y\ny\n");
        let ops = vec![
            Op::Replace { range: [a(SRC, 1), a(SRC, 3)], text: "z".into() },
            Op::Replace { range: [a(SRC, 2), a(SRC, 2)], text: "w".into() },
        ];
        assert!(apply(SRC, &ops).is_err());
    }

    #[test]
    fn echo_shows_new_anchors() {
        let r = apply(SRC, &[Op::Replace { range: [a(SRC, 2), a(SRC, 2)], text: "    uno();".into() }]).unwrap();
        let view = echo(&r.text, &r.touched);
        assert!(view.contains(&format!("2:{}|    uno();", tag("    uno();"))), "{view}");
    }

    #[test]
    fn untagged_ops_deserialize() {
        let ops: Vec<Op> =
            serde_json::from_str(r#"[{"range":["1:abc","2:def"],"text":""},{"after":"0","text":"x"},{"old":"a","new":"b"}]"#).unwrap();
        assert!(matches!(ops[0], Op::Replace { .. }));
        assert!(matches!(ops[1], Op::Insert { .. }));
        assert!(matches!(ops[2], Op::Exact { all: false, .. }));
    }

    #[test]
    fn strips_copied_display_anchors_only_when_they_dominate() {
        let copied = "1:da8|// hi
2:df0|export function f() {
3:aaa|}
";
        assert_eq!(
            strip_display_prefixes(copied),
            "// hi
export function f() {
}
"
        );
        let data = "1:abc|not really source
ordinary text
more text";
        assert_eq!(strip_display_prefixes(data), data);
    }

    #[test]
    fn flexible_exact_edit_repairs_unique_indentation() {
        let before = "if (x) {\n    // do nothing\n}\n";
        let op = Op::Exact { old: "      // do nothing".into(), new: "      run();".into(), all: false };
        let out = apply(before, &[op]).unwrap();
        assert!(out.text.contains("    run();"), "{}", out.text);
        assert_eq!(out.warnings.len(), 1);
    }

    #[test]
    fn exact_hit_at_indented_line_restores_continuation_indentation() {
        let before = "def f():\n    append(x)\n    step()\n";
        let op = Op::Exact { old: "append(x)\n".into(), new: "append(x)\nextra()\n".into(), all: false };
        let out = apply(before, &[op]).unwrap();
        assert!(out.text.contains("    append(x)\n    extra()\n    step()"), "{}", out.text);
    }

    #[test]
    fn repeated_insertion_edit_is_rejected_instead_of_duplicated() {
        let before = "def f():\n    return items\n";
        let op = Op::Exact { old: "return items".into(), new: "return items + [end]".into(), all: false };
        let once = match apply(before, std::slice::from_ref(&op)) {
            Ok(v) => v,
            Err(e) => panic!("{e}"),
        };
        assert!(once.text.contains("    return items + [end]"));
        let err = match apply(&once.text, &[op]) {
            Ok(_) => panic!("repeated edit unexpectedly applied"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("already applied"), "{err}");
    }
    #[test]
    fn duplicate_definition_insertion_is_rejected() {
        let before = "def f():
    return 1
";
        let op = Op::Exact {
            old: before.into(),
            new: "def f():
    return 1

def f():
    return 2
"
            .into(),
            all: false,
        };
        let err = match apply(before, &[op]) {
            Ok(_) => panic!("edit unexpectedly applied"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("duplicate existing definition"), "{err}");
    }

    #[test]
    fn numeric_blank_line_tag_does_not_become_a_line_number() {
        let before = "a\n\n\nb\n";
        let lines = index(before);
        let blank_tag = tag("");
        let partial = format!("{blank_tag}|");
        if blank_tag.parse::<usize>().is_ok() {
            assert!(resolve(before, &lines, &partial).is_err());
        }
    }

    #[test]
    fn range_end_disambiguates_repeated_partial_anchor() {
        let before = "def parse(text):\n    for line in text.splitlines():\n        if not line.strip():\n            continue\n        if line.startswith(\"#\"):\n            continue\n        print(line)\n";
        let lines = index(before);
        let repeated = &before[lines[3].start..lines[3].end];
        assert_eq!(repeated, &before[lines[5].start..lines[5].end]);
        let partial = format!("{}|{}", tag(repeated), repeated);
        assert!(resolve(before, &lines, &partial).is_err());
        let end = format!("4:{}", tag(repeated));
        let op = Op::Replace { range: [partial, end], text: "            pass".into() };
        let out = apply(before, &[op]).unwrap();
        assert!(out.text.lines().nth(3).is_some_and(|l| l.trim() == "pass"), "{}", out.text);
        assert!(out.text.lines().nth(5).is_some_and(|l| l.trim() == "continue"), "{}", out.text);
    }

    #[test]
    fn literal_anchor_like_text_wins_over_prefix_stripping() {
        let before = "12:abc|value\n";
        let op = Op::Exact { old: "12:abc|value".into(), new: "replacement".into(), all: false };
        let out = apply(before, &[op]).unwrap();
        assert_eq!(out.text, "replacement\n");
    }

    #[test]
    fn commenting_out_code_is_rejected() {
        let before = "def f():
    run()
";
        let op = Op::Exact { old: "    run()".into(), new: "    # run()".into(), all: false };
        let err = match apply(before, &[op]) {
            Ok(_) => panic!("edit unexpectedly applied"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("only comments out"), "{err}");
    }
}
