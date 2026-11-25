//! Tools that shape the agent's own working memory: the plan and the focus set.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Status, Step, Tool, args, is_binary, spec};
use crate::model::ToolSpec;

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
            "Set the task plan for work with three or more steps. Send the whole list every time; \
             keep exactly one step `active` while working and mark steps `done` as soon as they are. \
             The current plan is shown to you on every turn, so it survives long sessions.",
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
            let a: PlanArgs = args(input)?;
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
                let path = cx.writable(p)?;
                let bytes = std::fs::read(&path).map_err(|e| anyhow::anyhow!("{p}: {e}"))?;
                if is_binary(&bytes) {
                    bail!("{p} is binary and cannot be focused");
                }
                next.insert(cx.rel(&path));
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
