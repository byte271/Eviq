//! Context compiler: the request is a deterministic projection of the session log.
//!
//! - Messages before `drop` become a ledger line per turn (user words kept, actions listed).
//! - Messages before `fold` keep their structure but tool output shrinks to one-line summaries.
//! - Boundaries only move when the budget is exceeded, and then by half the remaining span, so
//!   the request prefix stays byte-identical for long stretches and provider caches keep hitting.
//! - User prompts are never model-summarized; extreme compression uses bounded deterministic
//!   excerpts with references, while exact records remain searchable with `recall`.

use std::collections::HashMap;
use std::fmt::Write;

use serde_json::Value;

use crate::message::{Block, Message, Role, ToolSpec};
use crate::session::{Record, Session};

/// The most recent messages are always sent verbatim.
const KEEP_RAW: usize = 8;
const FOLDED_TEXT: usize = 1500;
const FOLDED_ARG: usize = 300;

/// Content-aware token estimate. This is not a provider tokenizer, but it removes the large CJK
/// undercount and the smaller dense-code undercount that a single characters-per-token ratio has.
/// Runtime usage calibration still corrects the remaining provider-specific error.
pub fn text_tokens(text: &str) -> usize {
    let mut total = 0.0_f32;
    for c in text.chars() {
        total += if c.is_ascii_whitespace() {
            0.10
        } else if c.is_ascii_alphanumeric() || c == '_' {
            0.25
        } else if c.is_ascii() {
            0.55
        } else if matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}' | '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}') {
            1.0
        } else if c.is_alphanumeric() {
            0.65
        } else {
            0.35
        };
    }
    total.ceil().max(1.0) as usize
}

/// Chat wire format and provider templates add tokens around every message and tool block. These
/// small conservative constants keep long tool conversations from being underestimated.
const MESSAGE_WIRE: usize = 4;
const BLOCK_WIRE: usize = 6;

fn message_tokens(m: &Message) -> usize {
    m.blocks
        .iter()
        .map(|b| {
            BLOCK_WIRE
                + match b {
                    Block::Text { text } => text_tokens(text),
                    Block::Thinking { text, .. } => text_tokens(text),
                    Block::Reasoning { summary, .. } => summary.iter().map(|s| text_tokens(s)).sum(),
                    Block::OpenAiReasoningDetails { details } => text_tokens(&Value::Array(details.clone()).to_string()),
                    Block::ToolUse { input, name, .. } => text_tokens(name) + text_tokens(&input.to_string()),
                    Block::ToolResult { content, .. } => text_tokens(content),
                    Block::Image { .. } => 1_500,
                }
        })
        .sum()
}

/// Estimated tokens outside the projected conversation messages: system prompt, tool schemas and
/// their wire/template overhead. Max-output reservation is subtracted separately because it is a
/// provider token count rather than an estimate.
pub fn fixed_tokens(system: &str, tools: &[ToolSpec]) -> usize {
    MESSAGE_WIRE
        + BLOCK_WIRE
        + text_tokens(system)
        + tools
            .iter()
            .map(|t| MESSAGE_WIRE + BLOCK_WIRE + text_tokens(&t.name) + text_tokens(&t.description) + text_tokens(&t.schema.to_string()))
            .sum::<usize>()
}

pub fn project(s: &Session) -> Vec<Message> {
    project_messages(s, true)
}

fn project_messages(s: &Session, compact: bool) -> Vec<Message> {
    let msgs = &s.messages;
    let drop = s.drop.min(msgs.len());
    // Reasoning blocks stay only where the history they were produced from is unchanged: in the
    // current turn and after the latest fold epoch. Removing older ones is a leading run, which
    // providers accept; the latest assistant message keeps its block either way.
    let current = msgs.iter().rposition(Message::is_prompt).unwrap_or(0);
    let last_assistant = msgs.iter().rposition(|m| m.role == Role::Assistant);
    let strip_before = current.max(s.epoch).max(images_edited_before(msgs));
    let mut out: Vec<Message> = Vec::with_capacity(msgs.len() - drop + 1);
    let deep_fold = s.fold > msgs.len().saturating_sub(KEEP_RAW);
    for (i, m) in msgs.iter().enumerate().skip(drop) {
        let mut m = if i < s.fold { fold(m, s, deep_fold) } else { m.clone() };
        if i < strip_before && Some(i) != last_assistant {
            m.blocks.retain(|b| !matches!(b, Block::Thinking { .. } | Block::Reasoning { .. } | Block::OpenAiReasoningDetails { .. }));
        }
        out.push(m);
    }
    if drop > 0 {
        let note = Block::Text { text: ledger(&msgs[..drop], s) };
        match out.first_mut() {
            Some(first) if first.role == Role::User => first.blocks.insert(0, note),
            _ => out.insert(0, Message { role: Role::User, blocks: vec![note] }),
        }
    }
    keep_recent_images(&mut out);
    repair(&mut out);
    if compact && s.dir.is_some() {
        compact_results(&mut out);
    }
    out
}

fn compact_results(messages: &mut [Message]) {
    let mut calls = HashMap::new();
    let mut reads = HashMap::new();
    for m in messages {
        for b in &mut m.blocks {
            match b {
                Block::ToolUse { id, name, input } if matches!(name.as_str(), "read" | "shell") => {
                    calls.insert(id.clone(), (name.clone(), input.get("path").and_then(Value::as_str).map(str::to_owned)));
                }
                Block::Text { text } => {
                    if let Some((header, body)) = text.strip_prefix("<eviq-file path=\"").and_then(|view| view.split_once('\n'))
                        && let Some((path, _)) = header.split_once('"')
                        && let Some(body) = body.strip_suffix("\n</eviq-file>")
                        && body.len() > 600
                    {
                        reads.entry((path.to_owned(), crate::snapshot::Digest::of(body.as_bytes()))).or_insert(None);
                    }
                }
                Block::ToolResult { id, content, is_error } => {
                    let Some((name, path)) = calls.remove(id) else { continue };
                    if name == "shell" && content.len() > 4_000 {
                        *content = format!("{}\n[More saved output: recall with tool_id={id}.]", crate::tools::clip(content, 3_600));
                    } else if !*is_error
                        && content.len() > 600
                        && let Some(path) = path
                    {
                        let digest = crate::snapshot::Digest::of(content.strip_suffix('\n').unwrap_or(content).as_bytes());
                        match reads.entry((path, digest)) {
                            std::collections::hash_map::Entry::Occupied(entry) => {
                                let previous = entry
                                    .get()
                                    .as_deref()
                                    .map_or("the earlier focused file view".into(), |previous| format!("result {previous}"));
                                *content = format!("[Identical file read: see {previous}; recall with tool_id={id} for the exact output.]");
                            }
                            std::collections::hash_map::Entry::Vacant(entry) => {
                                entry.insert(Some(id.clone()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Screenshots go stale as soon as the screen changes; only the newest few are worth their tokens.
const KEEP_IMAGES: usize = 2;

/// Once older images are omitted, the history before the newest image has changed.
fn images_edited_before(msgs: &[Message]) -> usize {
    let images: Vec<usize> =
        msgs.iter().enumerate().flat_map(|(i, m)| m.blocks.iter().filter(|b| matches!(b, Block::Image { .. })).map(move |_| i)).collect();
    if images.len() > KEEP_IMAGES { images.last().copied().unwrap_or(0) } else { 0 }
}

fn keep_recent_images(msgs: &mut [Message]) {
    let mut seen = 0;
    for b in msgs.iter_mut().rev().flat_map(|m| m.blocks.iter_mut().rev()) {
        if let Block::Image { media_type, .. } = b {
            seen += 1;
            if seen > KEEP_IMAGES {
                *b = Block::Text { text: format!("[older {media_type} image omitted]") };
            }
        }
    }
}

/// An earlier file view or brief, superseded by later ones.
fn superseded(text: &str) -> String {
    let tag = text.lines().next().unwrap_or("");
    match tag.split_once("path=\"").and_then(|(_, rest)| rest.split_once('"')) {
        Some((path, _)) => format!("[earlier view of {path}, folded]"),
        None => "[earlier Eviq brief, folded]".into(),
    }
}

/// What a tool call gets as its result when the log has none: the process stopped (a crash, a
/// kill, a closed terminal) between recording the call and recording its result.
const NOT_RUN: &str = "Interrupted: Eviq stopped (a crash, a power cut or a closed terminal) after this call started and \
before its result was saved. It may have run partly or fully. Check its effects in the workspace before repeating it.";

/// Makes the conversation valid for every provider, whatever happened to the log. Same-role
/// neighbours are merged, every tool call gets exactly one result in the next user message (a
/// missing one says it never ran), results without a call are dropped, and the conversation
/// starts with the user. A pure function of the log, so the repaired request is the same on every
/// turn and prompt caches keep hitting.
fn repair(msgs: &mut Vec<Message>) {
    let not_run = |id: &str| Block::ToolResult { id: id.to_string(), content: NOT_RUN.into(), is_error: true };
    let mut merged: Vec<Message> = Vec::with_capacity(msgs.len());
    for m in msgs.drain(..) {
        match merged.last_mut() {
            Some(last) if last.role == m.role => last.blocks.extend(m.blocks),
            _ => merged.push(m),
        }
    }
    let mut out: Vec<Message> = Vec::with_capacity(merged.len() + 1);
    let mut pending: Vec<String> = Vec::new();
    for mut m in merged {
        match m.role {
            Role::User => {
                let mut results: Vec<Block> = Vec::new();
                let mut rest: Vec<Block> = Vec::new();
                for b in m.blocks.drain(..) {
                    match &b {
                        Block::ToolResult { id, .. } => {
                            let answered = results.iter().any(|r| matches!(r, Block::ToolResult { id: done, .. } if done == id));
                            if pending.contains(id) && !answered {
                                results.push(b);
                            }
                        }
                        _ => rest.push(b),
                    }
                }
                for id in &pending {
                    if !results.iter().any(|r| matches!(r, Block::ToolResult { id: done, .. } if done == id)) {
                        results.push(not_run(id));
                    }
                }
                pending.clear();
                results.extend(rest);
                if !results.is_empty() {
                    m.blocks = results;
                    out.push(m);
                }
            }
            Role::Assistant => {
                if !pending.is_empty() {
                    out.push(Message { role: Role::User, blocks: pending.drain(..).map(|id| not_run(&id)).collect() });
                }
                pending = m.tool_uses().map(|(id, _, _)| id.to_string()).collect();
                if !m.blocks.is_empty() {
                    out.push(m);
                }
            }
        }
    }
    if !pending.is_empty() {
        out.push(Message { role: Role::User, blocks: pending.iter().map(|id| not_run(id)).collect() });
    }
    if out.first().is_some_and(|m| m.role == Role::Assistant) {
        out.insert(0, Message::user_text("(continuing an earlier conversation)"));
    }
    *msgs = out;
}

fn fold(m: &Message, s: &Session, deep: bool) -> Message {
    let blocks = m
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Thinking { .. } | Block::Reasoning { .. } | Block::OpenAiReasoningDetails { .. } => None,
            Block::Image { media_type, .. } => Some(Block::Text { text: format!("[folded {media_type} image]") }),
            Block::Text { text } if m.role == Role::Assistant => Some(Block::Text { text: truncate(text, FOLDED_TEXT) }),
            Block::Text { text } if text.starts_with("<eviq-") => Some(Block::Text { text: superseded(text) }),
            // Ordinary folds preserve the person's exact words. Once even the protected raw tail
            // must be folded, exactness would make compression impossible; use deterministic head
            // and tail excerpts instead. The complete prompt remains in the append-only log.
            Block::Text { text } if deep && m.role == Role::User => Some(Block::Text { text: truncate_edges(text, FOLDED_TEXT) }),
            Block::ToolUse { id, name, input } => Some(Block::ToolUse { id: id.clone(), name: name.clone(), input: elide(input) }),
            Block::ToolResult { id, content, is_error } => Some(Block::ToolResult {
                id: id.clone(),
                content: format!(
                    "[folded] {}",
                    s.summaries.get(id).cloned().unwrap_or_else(|| truncate(content.lines().next().unwrap_or(""), 200))
                ),
                is_error: *is_error,
            }),
            other => Some(other.clone()),
        })
        .collect();
    Message { role: m.role, blocks }
}

fn elide(v: &Value) -> Value {
    match v {
        Value::String(s) if s.len() > FOLDED_ARG => Value::String(format!("<{} chars elided>", s.len())),
        Value::Array(a) => Value::Array(a.iter().map(elide).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), elide(v))).collect()),
        other => other.clone(),
    }
}

fn truncate_edges(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let head_max = max * 2 / 3;
    let tail_max = max / 3;
    let head_cut = (0..=head_max.min(s.len())).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
    let tail_cut = (s.len().saturating_sub(tail_max)..=s.len()).find(|&i| s.is_char_boundary(i)).unwrap_or(s.len());
    let head = &s[..head_cut];
    let tail = if tail_cut >= head_cut { &s[tail_cut..] } else { "" };
    format!("{}\n… [{} chars elided] …\n{}", head, s.len() - head_cut - tail.len(), tail)
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let cut = (0..=max).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
    format!("{}… [{} chars elided]", &s[..cut], s.len() - cut)
}

/// The compressed history inserted into a request is evidence, not a model-written summary. When
/// the detailed ledger would itself become a context problem, it degrades to bounded deterministic
/// excerpts plus message references; exact originals stay in the append-only session log and are
/// searchable with `recall` in every execution mode.
const LEDGER_CHARS: usize = 6_000;
const COMPACT_USER_EXCERPT: usize = 180;
const USER_SECTION_CHARS: usize = 2_600;
const COMPACT_ACTIONS: usize = 12;
const COMPACT_ACTION_EXCERPT: usize = 120;
const COMPACT_ANSWERS: usize = 6;
const COMPACT_ANSWER_EXCERPT: usize = 120;

fn one_line(text: &str, max: usize) -> String {
    truncate(&text.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

fn spread_positions(len: usize, cap: usize) -> Vec<usize> {
    if len <= cap {
        return (0..len).collect();
    }
    let cap = cap.max(2);
    let mut out = std::collections::BTreeSet::new();
    for k in 0..cap {
        out.insert((k * (len - 1)).div_ceil(cap - 1).min(len - 1));
    }
    let mut pos = 0;
    while out.len() < cap {
        out.insert(pos);
        pos += 1;
    }
    out.into_iter().collect()
}

fn pin_user(which: &str, i: usize, text: &str, width: usize) -> String {
    format!("- User [m{i}] ({which}): {}\n", one_line(text, width))
}

/// First and last user messages stay at higher fidelity. The middle is sampled.
/// Nothing here is written by a model.
fn compact_user_section(users: &[(usize, String)]) -> String {
    if users.is_empty() {
        return String::new();
    }
    for pin_width in [500, 240, 120] {
        let mut out = pin_user("first", users[0].0, &users[0].1, pin_width);
        if users.len() > 2 {
            let middle = &users[1..users.len() - 1];
            let positions = spread_positions(middle.len(), 12);
            for pos in &positions {
                let (i, text) = &middle[*pos];
                let _ = writeln!(out, "- User [m{i}]: {}", one_line(text, COMPACT_USER_EXCERPT));
            }
            if positions.len() < middle.len() {
                let _ = writeln!(
                    out,
                    "- … {} further user messages are only in the exact log (recall by their words).",
                    middle.len() - positions.len()
                );
            }
        }
        if users.len() > 1 {
            let (i, text) = users.last().unwrap();
            out.push_str(&pin_user("last", *i, text, pin_width));
        }
        if out.len() <= USER_SECTION_CHARS {
            return out;
        }
    }
    let (i, text) = &users[0];
    let mut out = pin_user("first", *i, text, 80);
    if let Some((i, text)) = users.last().filter(|_| users.len() > 1) {
        out.push_str(&pin_user("last", *i, text, 80));
    }
    out
}

fn ledger_header(s: &Session, msgs: &[Message]) -> String {
    let last = msgs.len().saturating_sub(1);
    let recall = if s.dir.is_some() {
        " Exact originals remain in this session's append-only local log; use `recall` with distinctive words before guessing."
    } else {
        ""
    };
    format!("[Eviq] Earlier in this session [m0..m{last}] (deterministic condensed evidence; the workspace on disk is current).{recall}\n")
}

fn ledger(msgs: &[Message], s: &Session) -> String {
    let mut detailed = ledger_header(s, msgs);
    let mut users: Vec<(usize, String)> = Vec::new();
    let mut actions: Vec<(usize, String)> = Vec::new();
    let mut answers: Vec<(usize, String)> = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        match m.role {
            Role::User => {
                for b in &m.blocks {
                    if let Block::Text { text } = b
                        && !text.starts_with("<eviq-")
                    {
                        users.push((i, text.clone()));
                        let _ = writeln!(detailed, "- User [m{i}]: {}", truncate(text, FOLDED_TEXT).replace('\n', "\n  "));
                    }
                }
            }
            Role::Assistant => {
                for (id, name, _) in m.tool_uses() {
                    let summary = s.summaries.get(id).map_or(name, String::as_str).to_string();
                    actions.push((i, summary.clone()));
                    let _ = writeln!(detailed, "  · [m{i}] {summary}");
                }
                let text = m.text();
                if !text.trim().is_empty() {
                    answers.push((i, text.trim().to_string()));
                    let _ = writeln!(detailed, "  Assistant [m{i}]: {}", truncate(text.trim(), 300).replace('\n', " "));
                }
            }
        }
    }
    if detailed.len() <= LEDGER_CHARS {
        return detailed;
    }

    let mut out = ledger_header(s, msgs);
    let compression_note = if s.dir.is_some() {
        "Projection compressed deterministically; shown details are evidence excerpts, and exact originals stay in the local session log."
    } else {
        "Projection compressed deterministically; shown details are evidence excerpts."
    };
    let _ = writeln!(out, "{compression_note}\n");

    out.push_str(&compact_user_section(&users));

    let action_start = actions.len().saturating_sub(COMPACT_ACTIONS);
    let recent_actions = &actions[action_start..];
    let mut pos = 0;
    while pos < recent_actions.len() {
        let (i, summary) = &recent_actions[pos];
        let mut end = pos + 1;
        while end < recent_actions.len() && recent_actions[end].1 == *summary {
            end += 1;
        }
        let repeat = end - pos;
        let summary = one_line(summary, COMPACT_ACTION_EXCERPT);
        if repeat > 1 {
            let _ = writeln!(out, "  · [m{i}] {summary} ×{repeat}");
        } else {
            let _ = writeln!(out, "  · [m{i}] {summary}");
        }
        pos = end;
    }
    if action_start > 0 {
        let _ = writeln!(out, "  · … {action_start} earlier actions are only in the exact log.");
    }

    let answer_start = answers.len().saturating_sub(COMPACT_ANSWERS);
    for (i, text) in &answers[answer_start..] {
        let _ = writeln!(out, "  Assistant [m{i}]: {}", one_line(text, COMPACT_ANSWER_EXCERPT));
    }
    if answer_start > 0 {
        let _ = writeln!(out, "  … {answer_start} earlier assistant messages are only in the exact log.");
    }
    out
}

pub fn size(msgs: &[Message]) -> usize {
    msgs.iter().map(|m| MESSAGE_WIRE + message_tokens(m)).sum()
}

pub(crate) fn compact_history(s: &mut Session) -> anyhow::Result<bool> {
    let at = s.messages.len().saturating_sub(KEEP_RAW);
    if at <= s.fold {
        return Ok(false);
    }
    s.record(Record::Fold { at })?;
    Ok(true)
}

/// The next boundary move needed to fit `budget` tokens, if any. Apply it and call again.
pub fn rebalance(s: &Session, budget: usize) -> Option<Record> {
    if size(&project(s)) <= budget {
        return None;
    }
    let limit = s.messages.len().saturating_sub(KEEP_RAW);
    if s.fold < limit {
        let at = s.fold + (limit - s.fold).div_ceil(2);
        return Some(Record::Fold { at });
    }
    // Drop at a point where the remaining history can start cleanly: a prompt or an assistant
    // message (the ledger becomes the user message before it).
    let target = s.drop + (limit.saturating_sub(s.drop)).div_ceil(2);
    let clean = |i: &usize| s.messages.get(*i).is_some_and(|m| m.role == Role::Assistant || m.is_prompt());
    if let Some(next) = (target.max(s.drop + 1)..=limit).find(clean).or_else(|| (s.drop + 1..target).rev().find(clean)) {
        return Some(Record::Drop { at: next });
    }
    // The normal raw tail can still be far over budget when one or two recent tool results are
    // enormous. As a last resort, fold deeper into that tail rather than sending a request the
    // provider is guaranteed to reject. Exact bytes remain recoverable with recall.
    let len = s.messages.len();
    if s.fold < len {
        let lower = s.fold.max(limit);
        let at = lower + (len - lower).div_ceil(2);
        return Some(Record::Fold { at });
    }
    // If deterministic excerpts still cannot fit, the last resort is to move more of the
    // conversation into the bounded ledger. Even the current prompt may be represented that way:
    // it remains exact in the session log and searchable, while the model receives only evidence
    // that physically fits.
    let target = s.drop + (len.saturating_sub(s.drop)).div_ceil(2);
    let deep_clean = |i: &usize| *i == len || clean(i);
    let next = (target.max(s.drop + 1)..=len).find(deep_clean).or_else(|| (s.drop + 1..target).rev().find(deep_clean))?;
    Some(Record::Drop { at: next })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_images_are_kept() {
        let img = |d: &str| Block::Image { media_type: "image/png".into(), data: d.into() };
        let mut msgs =
            vec![Message { role: Role::User, blocks: vec![img("a"), img("b")] }, Message { role: Role::User, blocks: vec![img("c")] }];
        keep_recent_images(&mut msgs);
        assert!(matches!(&msgs[0].blocks[0], Block::Text { text } if text == "[older image/png image omitted]"));
        assert!(matches!(&msgs[0].blocks[1], Block::Image { data, .. } if data == "b"));
        assert!(matches!(&msgs[1].blocks[0], Block::Image { data, .. } if data == "c"));
    }
    use serde_json::json;

    #[test]
    fn compact_results_keep_earliest_view_and_preserve_exact_transcript() {
        let mut s = Session::ephemeral();
        s.dir = Some(std::path::PathBuf::new());
        let body = format!("1:abc|{}", "α".repeat(400));
        s.messages.push(Message::user_text(format!("<eviq-file path=\"a.py\" lines=\"1\">\n{body}\n</eviq-file>")));
        for (id, name, input, content) in [
            ("r1", "read", json!({"path":"a.py"}), format!("{body}\n")),
            ("r2", "read", json!({"path":"a.py"}), format!("{body} \n")),
            ("s1", "shell", json!({"command":"pytest"}), format!("head\n{}\n1 failed\n[exit 1, 0.3s]", "é".repeat(3000))),
        ] {
            s.messages.push(Message { role: Role::Assistant, blocks: vec![Block::ToolUse { id: id.into(), name: name.into(), input }] });
            s.messages.push(Message { role: Role::User, blocks: vec![Block::ToolResult { id: id.into(), content, is_error: id == "s1" }] });
        }
        let before = project_messages(&s, false);
        let after = project(&s);
        let content = |messages: &[Message], i: usize| match &messages[i].blocks[0] {
            Block::ToolResult { content, .. } => content.clone(),
            _ => panic!("expected tool result"),
        };
        assert!(content(&after, 2).contains("earlier focused file view"));
        assert_eq!(content(&after, 4), content(&before, 4));
        assert!(content(&after, 6).contains("1 failed\n[exit 1, 0.3s]"));
        assert!(content(&after, 6).contains("tool_id=s1"));
        assert!(content(&s.messages, 6).len() > 6_000);
        s.messages.push(Message { role: Role::Assistant, blocks: vec![Block::Text { text: "Next".into() }] });
        assert_eq!(project(&s)[..after.len()], after);
    }

    #[test]
    fn manual_compaction_keeps_the_transcript_and_recent_context() {
        let mut s = session(10, 2048);
        let old_len = s.messages.len();
        let old_size = size(&project(&s));
        assert!(compact_history(&mut s).unwrap());
        assert_eq!(s.messages.len(), old_len);
        assert_eq!(s.fold, old_len - KEEP_RAW);
        assert!(size(&project(&s)) < old_size);
        assert!(!compact_history(&mut s).unwrap());
    }

    fn session(turns: usize, result_size: usize) -> Session {
        let mut s = Session::ephemeral();
        for t in 0..turns {
            s.messages.push(Message::user_text(format!("prompt {t}")));
            let id = format!("t{t}");
            s.messages.push(Message {
                role: Role::Assistant,
                blocks: vec![
                    Block::Thinking { text: "hmm".into(), signature: "sig".into() },
                    Block::ToolUse { id: id.clone(), name: "read".into(), input: json!({"path": "f"}) },
                ],
            });
            s.messages.push(Message {
                role: Role::User,
                blocks: vec![Block::ToolResult { id: id.clone(), content: "x".repeat(result_size), is_error: false }],
            });
            s.messages.push(Message { role: Role::Assistant, blocks: vec![Block::Text { text: format!("answer {t}") }] });
            s.summaries.insert(id, format!("read f (turn {t})"));
        }
        s
    }

    fn settle(s: &mut Session, budget: usize) -> usize {
        let mut moves = 0;
        while let Some(r) = rebalance(s, budget) {
            match r {
                Record::Fold { at } => s.fold = at,
                Record::Drop { at } => s.drop = at,
                _ => unreachable!(),
            }
            moves += 1;
            assert!(moves < 100);
        }
        moves
    }

    #[test]
    fn broken_logs_are_repaired_into_valid_conversations() {
        let call = |id: &str| Block::ToolUse { id: id.into(), name: "read".into(), input: json!({}) };
        let result = |id: &str| Block::ToolResult { id: id.into(), content: "ok".into(), is_error: false };
        let mut s = Session::ephemeral();
        s.messages = vec![
            Message { role: Role::Assistant, blocks: vec![Block::Text { text: "hello".into() }] },
            Message::user_text("go"),
            Message { role: Role::Assistant, blocks: vec![call("a"), call("b")] },
            Message { role: Role::User, blocks: vec![result("a"), result("zzz")] },
            Message { role: Role::Assistant, blocks: vec![call("c")] },
            Message::user_text("still there?"),
            Message { role: Role::Assistant, blocks: vec![call("d")] },
        ];
        let p = project(&s);
        assert_eq!(p[0].role, Role::User, "a conversation starts with the user");
        for w in p.windows(2) {
            assert_ne!(w[0].role, w[1].role, "roles alternate");
            let calls: Vec<&str> = w[0].tool_uses().map(|(id, _, _)| id).collect();
            if w[0].role == Role::Assistant && !calls.is_empty() {
                let results: Vec<&str> = w[1]
                    .blocks
                    .iter()
                    .filter_map(|b| if let Block::ToolResult { id, .. } = b { Some(id.as_str()) } else { None })
                    .collect();
                assert_eq!(results, calls, "every call has exactly one result, and no stray ones");
            }
        }
        let last = p.last().unwrap();
        assert!(
            matches!(&last.blocks[0], Block::ToolResult { id, is_error: true, content } if id == "d" && content.starts_with("Interrupted"))
        );
        assert_eq!(project(&s), p, "the repair is the same every time");
    }

    #[test]
    fn earlier_views_fold_to_one_line_and_stay_out_of_the_ledger() {
        let mut s = session(4, 10);
        s.messages[0].blocks.push(Block::Text { text: "<eviq-file path=\"a.rs\" lines=\"2\">\n1:abc|x\n</eviq-file>".into() });
        s.messages[0].blocks.push(Block::Text { text: "<eviq-brief>\nPlan:\n</eviq-brief>".into() });
        s.fold = 4;
        let all: String = project(&s)[0].blocks.iter().map(|b| format!("{b:?}")).collect();
        assert!(all.contains("[earlier view of a.rs, folded]") && all.contains("[earlier Eviq brief, folded]"), "{all}");
        assert!(!all.contains("1:abc|x"));
        assert!(!ledger(&s.messages[..1], &s).contains("eviq-file"));
        assert_eq!(s.messages[0].words(), "prompt 0", "the prompt is still the user's words");
    }

    #[test]
    fn under_budget_nothing_moves() {
        let s = session(3, 100);
        assert!(rebalance(&s, 100_000).is_none());
        let p = project(&s);
        assert_eq!(p.len(), 12);
        let thinking = p.iter().flat_map(|m| &m.blocks).filter(|b| matches!(b, Block::Thinking { .. })).count();
        assert_eq!(thinking, 1, "only the current turn keeps thinking");
    }

    #[test]
    fn folds_before_dropping_and_keeps_prompts() {
        let mut s = session(10, 20_000);
        settle(&mut s, 20_000);
        assert!(s.fold > 0);
        let p = project(&s);
        assert!(size(&p) <= 20_000);
        let all: String = p.iter().map(|m| format!("{m:?}")).collect();
        assert!(all.contains("[folded] read f (turn 0)") || all.contains("User: prompt 0"));
        assert!(all.contains("prompt 9"));
        assert_eq!(p[0].role, Role::User);
    }

    #[test]
    fn drops_into_ledger_when_folding_is_not_enough() {
        let mut s = session(40, 10);
        settle(&mut s, 400);
        assert!(s.drop > 0);
        let p = project(&s);
        let Block::Text { text } = &p[0].blocks[0] else { panic!() };
        assert!(text.starts_with("[Eviq] Earlier") && text.contains("- User [m0]: prompt 0"), "{text}");
        assert!(text.contains("· [m1] read f (turn 0)"), "{text}");
    }

    fn projected_bytes(msgs: &[Message]) -> usize {
        msgs.iter()
            .flat_map(|m| &m.blocks)
            .map(|b| match b {
                Block::Text { text } => text.len(),
                Block::Thinking { text, .. } => text.len(),
                Block::Reasoning { summary, .. } => summary.iter().map(|s| s.len()).sum(),
                Block::OpenAiReasoningDetails { details } => Value::Array(details.clone()).to_string().len(),
                Block::ToolUse { input, name, .. } => name.len() + input.to_string().len(),
                Block::ToolResult { content, .. } => content.len(),
                Block::Image { data, .. } => data.len(),
            })
            .sum()
    }

    #[test]
    fn ten_megabytes_of_tool_output_projects_below_one_megabyte() {
        let mut s = session(100, 100_000);
        s.dir = Some(std::path::PathBuf::new());
        settle(&mut s, 20_000);
        let p = project(&s);
        let raw = projected_bytes(&s.messages);
        let compressed = projected_bytes(&p);
        assert!(raw >= 10_000_000, "{raw}");
        assert!(compressed < 1_000_000, "{compressed} bytes from {raw}");
        assert!(compressed * 10 <= raw, "{compressed} bytes from {raw}");
        assert!(size(&p) <= 20_000, "{} tokens from {raw} raw bytes", size(&p));
    }

    #[test]
    fn huge_recent_user_prompts_are_deterministically_excerpted_in_deep_folds() {
        let mut s = Session::ephemeral();
        for i in 0..10 {
            s.messages.push(Message::user_text(format!("start {i} {} end {i}", "x".repeat(20_000))));
        }
        settle(&mut s, 3_000);
        let p = project(&s);
        assert!(size(&p) <= 3_000, "{} tokens", size(&p));
        let text = p.iter().map(Message::text).collect::<Vec<_>>().join("\n");
        assert!(text.contains("chars elided"), "{text}");
        assert!(text.contains("start 9"), "{text}");
        assert!(text.contains("end 9"), "{text}");
    }

    #[test]
    fn long_dropped_history_becomes_bounded_evidence_with_exact_recall_refs() {
        let mut s = session(160, 100);
        s.dir = Some(std::path::PathBuf::new());
        let text = ledger(&s.messages, &s);
        assert!(text.len() <= LEDGER_CHARS, "{} > {LEDGER_CHARS}", text.len());
        assert!(text.contains("deterministic condensed evidence"), "{text}");
        assert!(text.contains("use `recall`"), "{text}");
        assert!(text.contains("- User [m0] (first): prompt 0"), "{text}");
        assert!(text.contains("- User [m636] (last): prompt 159"), "{text}");
        assert!(text.contains("further user messages"), "{text}");
    }

    #[test]
    fn many_long_user_prompts_still_fit_the_context_budget() {
        let mut s = session(120, 100);
        for (turn, m) in s.messages.iter_mut().enumerate() {
            if m.is_prompt() {
                *m = Message::user_text(format!("prompt {} {}", turn, "x".repeat(500)));
            }
        }
        s.dir = Some(std::path::PathBuf::new());
        settle(&mut s, 5_000);
        let p = project(&s);
        assert!(size(&p) <= 5_000, "{} tokens", size(&p));
    }

    #[test]
    fn projection_is_stable_between_epochs() {
        let mut s = session(6, 4_000);
        settle(&mut s, 6_000);
        let before = project(&s);
        s.messages.push(Message::user_text("small follow-up"));
        assert!(rebalance(&s, 6_000).is_none());
        let mut before = before;
        before.iter_mut().for_each(|m| m.blocks.retain(|b| !matches!(b, Block::Thinking { .. })));
        let after = project(&s);
        assert!(after[..before.len()] == before[..], "prefix changed between epochs");
    }

    #[test]
    fn older_openai_reasoning_details_are_stripped_but_latest_are_preserved() {
        let details =
            Block::OpenAiReasoningDetails { details: vec![serde_json::json!({"type": "reasoning.encrypted", "data": "x", "index": 0})] };
        let mut s = Session::ephemeral();
        s.messages = vec![
            Message::user_text("first"),
            Message { role: Role::Assistant, blocks: vec![details.clone()] },
            Message::user_text("second"),
            Message { role: Role::Assistant, blocks: vec![details.clone()] },
        ];

        let projected = project(&s);
        let assistants = projected.iter().filter(|message| message.role == Role::Assistant).collect::<Vec<_>>();
        assert_eq!(assistants.len(), 1, "the earlier metadata-only assistant message is omitted after stripping");
        assert!(assistants[0].blocks.iter().any(|b| matches!(b, Block::OpenAiReasoningDetails { .. })));
    }

    #[test]
    fn token_estimate_is_content_aware() {
        assert!(text_tokens("你好世界") >= 4);
        assert!(text_tokens("fn main() { println!(\"x\"); }") >= 10);
        assert!(text_tokens("hello world") < "hello world".len());
    }
}
