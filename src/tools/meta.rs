//! Tools that shape the agent's own working memory: the plan, notes and the focus set.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Note, Outcome, Status, Step, Tool, args, is_binary, spec};
use crate::message::ToolSpec;

/// Notes kept per task; the oldest go first.
const MAX_NOTES: usize = 20;
const NOTE_CHARS: usize = 300;

pub struct NoteTool;

impl Tool for NoteTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "note",
            "Keep something you will need later in this task: a `fact` you established (with where you saw \
             it), a `decision` you made, or a `constraint` you must respect. Notes are restated in every \
             <eviq-brief>, so they survive long sessions and folded history. Pass `forget` with a note's \
             number to delete it. Keep notes short; do not copy code.",
            json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["fact", "decision", "constraint"]},
                    "text": {"type": "string"},
                    "forget": {"type": "integer", "minimum": 1}
                }
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        match input.get("forget").and_then(Value::as_u64) {
            Some(n) => format!("note: forget {n}"),
            None => format!("note: {}", super::str_arg(input, "text").chars().take(60).collect::<String>()),
        }
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let mut st = cx.state.lock().unwrap();
            if let Some(n) = input.get("forget").and_then(Value::as_u64) {
                let i = usize::try_from(n).unwrap_or(0).saturating_sub(1);
                if i >= st.notes.len() {
                    bail!("there is no note {n}; there are {}", st.notes.len());
                }
                let gone = st.notes.remove(i);
                return Ok(Outcome::ok(format!("Forgot note {n}: {}", gone.text), format!("note: forgot {n}")));
            }
            let kind = super::str_arg(&input, "kind");
            let kind = if matches!(kind, "fact" | "decision" | "constraint") { kind } else { "fact" };
            let text: String = super::str_arg(&input, "text").trim().chars().take(NOTE_CHARS).collect();
            if text.is_empty() {
                bail!("`text` is empty");
            }
            if st.notes.iter().any(|n| n.text == text) {
                return Ok(Outcome::ok("Already noted.", "note: already noted"));
            }
            st.notes.push(Note { kind: kind.into(), text });
            if st.notes.len() > MAX_NOTES {
                st.notes.remove(0);
            }
            let n = st.notes.len();
            Ok(Outcome::ok(format!("Noted as {n}."), format!("note {n} ({kind})")))
        })
    }
}

/// Upper bound on focused file bytes, which are re-sent with every request.
pub const FOCUS_BUDGET: u64 = 96 * 1024;

pub struct Plan;

#[derive(Deserialize)]
struct PlanArgs {
    steps: Vec<Step>,
}

pub fn render_plan(steps: &[Step]) -> String {
    let mut out = String::new();
    for s in steps {
        let mark = match s.status {
            Status::Done => "[x]",
            Status::Active => "[>]",
            Status::Pending => "[ ]",
        };
        let _ = writeln!(out, "{mark} {}", s.text);
    }
    out
}

impl Tool for Plan {
    fn spec(&self) -> ToolSpec {
        spec(
            "plan",
            "Keep the task's checklist, for work with three or more steps. Send the whole list every \
             time: short imperative steps, exactly one `active` while you work, each marked `done` as soon \
             as it is, new steps added when you discover them and stale ones removed. The user sees the \
             checklist live, and it is restated to you every turn, so it survives long sessions.",
            json!({
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "active", "done"]}
                            },
                            "required": ["text", "status"]
                        }
                    }
                },
                "required": ["steps"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        let n = input.get("steps").and_then(Value::as_array).map_or(0, Vec::len);
        format!("plan ({n} steps)")
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let mut a: PlanArgs = args(input)?;
            a.steps.retain(|s| !s.text.trim().is_empty());
            // One step is in progress at a time: keep the first `active`, the rest wait.
            let mut seen_active = false;
            for s in &mut a.steps {
                if s.status == Status::Active {
                    if seen_active {
                        s.status = Status::Pending;
                    }
                    seen_active = true;
                }
            }
            let done = a.steps.iter().filter(|s| s.status == Status::Done).count();
            let total = a.steps.len();
            let text = render_plan(&a.steps);
            cx.state.lock().unwrap().plan = a.steps;
            Ok(Outcome::ok(text, format!("plan {done}/{total} done")))
        })
    }
}

pub struct Focus;

#[derive(Deserialize)]
struct FocusArgs {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    drop: Vec<String>,
}

impl Tool for Focus {
    fn spec(&self) -> ToolSpec {
        spec(
            "focus",
            "Manage your focus set: files whose *current* contents (with anchors) are shown to you at \
             the end of every request, always fresh from disk. Focus the few files you are actively \
             changing instead of re-reading them; drop them when done. Budget: 96 KB in total.",
            json!({
                "type": "object",
                "properties": {
                    "add": {"type": "array", "items": {"type": "string"}},
                    "drop": {"type": "array", "items": {"type": "string"}}
                }
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        let list = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_array)
                .map_or(String::new(), |a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        };
        match (list("add"), list("drop")) {
            (a, d) if d.is_empty() => format!("focus +{a}"),
            (a, d) if a.is_empty() => format!("focus -{d}"),
            (a, d) => format!("focus +{a} -{d}"),
        }
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: FocusArgs = args(input)?;
            let mut next = cx.state.lock().unwrap().focus.clone();
            for p in &a.drop {
                next.remove(&cx.rel(&cx.path(p)));
            }
            for p in &a.add {
                let bytes = cx.attachment(p, FOCUS_BUDGET)?;
                if is_binary(&bytes) {
                    bail!("{p} is binary and cannot be focused");
                }
                next.insert(cx.rel(&cx.path(p)));
            }
            let mut total = 0;
            let mut listing = String::new();
            for rel in &next {
                let size = std::fs::metadata(cx.root.join(rel)).map_or(0, |m| m.len());
                total += size;
                let _ = writeln!(listing, "{rel} ({size} bytes)");
            }
            if total > FOCUS_BUDGET {
                bail!("focus set would be {total} bytes (budget {FOCUS_BUDGET}); drop files or read ranges instead");
            }
            let n = next.len();
            cx.state.lock().unwrap().focus = next;
            let body = if n == 0 { "focus set is empty".to_string() } else { listing };
            Ok(Outcome::ok(body, format!("focus ({n} files, {total} bytes)")))
        })
    }
}
