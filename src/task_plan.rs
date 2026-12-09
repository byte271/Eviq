//! Model-assisted decomposition of a large objective into the durable task graph.
//!
//! The planner is never trusted because it is a model: output is schema-shaped when the provider
//! supports it, parsed strictly otherwise, validated deterministically, and queued only after the
//! user approves the exact plan.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::agent::Agent;
use crate::message::{Message, Request};

pub(crate) const MAX_PLANNED_TASKS: usize = 8;
const MAX_TITLE_CHARS: usize = 120;
const MAX_BRIEF_CHARS: usize = 2_400;
const MAX_FILES: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlannedTask {
    pub title: String,
    pub brief: String,
    /// 1-based positions of earlier tasks in this proposed list.
    pub depends_on: Vec<usize>,
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "tasks": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_PLANNED_TASKS,
                "items": {
                    "type": "object",
                    "properties": {
                        "title": {"type": "string", "maxLength": MAX_TITLE_CHARS, "description": "Short user-facing label, at most 120 characters"},
                        "brief": {"type": "string", "maxLength": MAX_BRIEF_CHARS, "description": "Complete self-contained worker instruction without the verification line"},
                        "verification": {"type": "string", "maxLength": 600, "description": "Concrete evidence the worker must produce, such as exact output, inspection result, or passing test"},
                        "depends_on": {
                            "type": "array",
                            "items": {"type": "integer", "minimum": 1},
                            "uniqueItems": true,
                            "description": "1-based positions of earlier tasks in this same list; use [] when independent"
                        }
                    },
                    "required": ["title", "brief", "verification", "depends_on"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["tasks"],
        "additionalProperties": false
    })
}

/// Extracts the first balanced JSON object. Structured providers already return exactly one;
/// this fallback only repairs prose/fences around the same object for providers without schemas.
fn json_object(text: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str(text.trim()) {
        return Some(value);
    }
    let mut scan = 0;
    while scan < text.len() {
        let start = scan + text.get(scan..)?.find('{')?;
        let Some(end) = crate::provider::object_end(text, start) else {
            scan = start + 1;
            continue;
        };
        if let Ok(value) = serde_json::from_str(text[start..end].trim()) {
            return Some(value);
        }
        scan = start + 1;
    }
    None
}

fn normalized_title(raw: &str, index: usize) -> Result<String> {
    if raw.chars().any(char::is_control) {
        bail!("task {index} title contains control characters");
    }
    let title = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        bail!("task {index} has an empty title");
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        bail!("task {index} title is longer than {MAX_TITLE_CHARS} characters");
    }
    Ok(title)
}

fn normalized_brief(raw: &str, index: usize, field: &str) -> Result<String> {
    if raw.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')) {
        bail!("task {index} {field} contains control characters");
    }
    let brief = raw.replace("\r\n", "\n").replace('\r', "\n").trim().to_string();
    if brief.is_empty() {
        bail!("task {index} has an empty {field}");
    }
    if brief.chars().count() > MAX_BRIEF_CHARS {
        bail!("task {index} {field} is longer than {MAX_BRIEF_CHARS} characters");
    }
    Ok(brief)
}

fn validate(value: Value) -> Result<Vec<PlannedTask>> {
    if let Some(object) = value.as_object()
        && let Some(key) = object.keys().find(|key| key.as_str() != "tasks")
    {
        bail!("planner output has unexpected field `{key}`");
    }
    let items = value.get("tasks").and_then(Value::as_array).context("planner output is missing the `tasks` array")?;
    if items.is_empty() {
        bail!("planner returned no tasks");
    }
    if items.len() > MAX_PLANNED_TASKS {
        bail!("planner returned {} tasks; the maximum is {MAX_PLANNED_TASKS}", items.len());
    }
    let mut out = Vec::new();
    let mut titles = std::collections::BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let position = index + 1;
        let object = item.as_object().with_context(|| format!("task {position} is not an object"))?;
        let title = normalized_title(
            object.get("title").and_then(Value::as_str).with_context(|| format!("task {position} is missing string field `title`"))?,
            position,
        )?;
        let brief = normalized_brief(
            object.get("brief").and_then(Value::as_str).with_context(|| format!("task {position} is missing string field `brief`"))?,
            position,
            "brief",
        )?;
        let verification = normalized_brief(
            object
                .get("verification")
                .and_then(Value::as_str)
                .with_context(|| format!("task {position} is missing string field `verification`"))?,
            position,
            "verification",
        )?;
        if verification.trim().chars().count() < 8 {
            bail!("task {position} verification is too vague");
        }
        let brief = format!("{brief}\nVerification: {}", verification.trim().replace('\n', " "));
        let brief = normalized_brief(&brief, position, "brief")?;
        if !titles.insert(title.to_ascii_lowercase()) {
            bail!("duplicate planned task title `{title}`");
        }
        for key in object.keys() {
            if !matches!(key.as_str(), "title" | "brief" | "verification" | "depends_on") {
                bail!("task {position} has unexpected field `{key}`");
            }
        }
        let mut depends_on = Vec::new();
        let raw_deps = object.get("depends_on").with_context(|| format!("task {position} is missing array field `depends_on`"))?;
        {
            let deps = raw_deps.as_array().with_context(|| format!("task {position} field `depends_on` is not an array"))?;
            for dep in deps {
                let dep = dep.as_u64().with_context(|| format!("task {position} has a non-integer dependency"))? as usize;
                if dep == 0 {
                    bail!("task {position} uses dependency 0; dependencies are 1-based positions");
                }
                if dep == position {
                    bail!("task {position} depends on itself");
                }
                if dep > position {
                    bail!("task {position} depends on later task {dep}; list dependencies before dependents");
                }
                if !depends_on.contains(&dep) {
                    depends_on.push(dep);
                }
            }
        }
        depends_on.sort_unstable();
        out.push(PlannedTask { title, brief, depends_on });
    }
    Ok(out)
}

pub(crate) fn parse(text: &str) -> Result<Vec<PlannedTask>> {
    let value = json_object(text).context("planner output did not contain a complete JSON object")?;
    validate(value)
}

fn safe_path(path: &str) -> String {
    path.chars().map(|c| if c.is_control() { '�' } else { c }).collect()
}

/// A bounded project shape, not file contents: enough for ownership boundaries without turning
/// planning into a second full-code exploration pass.
fn workspace_inventory(root: &Path) -> Vec<String> {
    let filter_root = root.to_path_buf();
    let mut out = Vec::new();
    for entry in ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .add_custom_ignore_filename(".eviqignore")
        .filter_entry(move |e| e.file_name() != ".git" && !crate::snapshot::generated_artifact_in(&filter_root, e.path()))
        .build()
        .flatten()
    {
        if entry.file_type().is_some_and(|kind| kind.is_file() || kind.is_symlink())
            && let Ok(path) = entry.path().strip_prefix(root)
            && let Some(path) = path.to_str()
        {
            out.push(safe_path(path));
            if out.len() >= MAX_FILES {
                break;
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn prompt(
    objective: &str,
    existing: &[crate::tasks::Task],
    files: Vec<String>,
    project_instructions: Option<&str>,
    configured_instructions: Option<&str>,
) -> String {
    let existing: Vec<Value> = existing
        .iter()
        .map(|task| {
            json!({
                "id": task.id,
                "status": task.status.name(),
                "title": task.title,
                "blocked_by": task.blocked_by,
            })
        })
        .collect();
    let input = json!({
        "objective": objective,
        "existing_persistent_tasks": existing,
        "workspace_files": files,
        "project_instructions": project_instructions.unwrap_or(""),
        "configured_system_instructions": configured_instructions.unwrap_or(""),
    });
    format!(
        "Decompose the objective into a durable execution graph for isolated worker sessions. Project and configured instructions constrain the plan.\n\
         Each worker sees only its own task brief, not this planning conversation, so `brief` must be self-contained for an agent with file and shell tools: goal, relevant files or areas, constraints, and execution steps, not human GUI or editor actions; normally one to three sentences and under 600 characters. Put concrete acceptance evidence in the separate `verification` field, preserving exact requirements instead of weakening words like `exactly` into `contains`; if no executable check exists, state the exact inspection evidence there. A dependent worker does not see earlier worker replies, only the merged workspace, so any needed dependency output must be a named workspace artifact or restated in the dependent brief.\n\
         Split work only when ownership is genuinely separable; use one task for a small or tightly coupled objective. Prefer independent tasks that can run in parallel. Never create overlapping write ownership. Dependencies use 1-based positions of earlier tasks in the same returned list; the first task always has `depends_on: []`. Return at most {MAX_PLANNED_TASKS} tasks.\n\
         Input JSON:\n```json\n{}\n```\n\
         Output shape exactly: `{{\"tasks\":[{{\"title\":\"short label\",\"brief\":\"complete worker instruction\",\"verification\":\"concrete evidence\",\"depends_on\":[]}}]}}`. Every task object must include `title`, `brief`, `verification` and `depends_on`; no other fields. Replace every placeholder string with task-specific content. Return only that JSON object. No markdown, explanation, or extra text.",
        serde_json::to_string_pretty(&input).unwrap_or_else(|_| input.to_string())
    )
}

/// Proposes a validated task graph. One exact retry is allowed because providers without grammar
/// enforcement can wrap or slightly malformed-shape otherwise useful output; malformed output is
/// never repaired into semantics Eviq cannot verify.
pub(crate) async fn propose(agent: &mut Agent, objective: &str, existing: &[crate::tasks::Task]) -> Result<Vec<PlannedTask>> {
    let files = workspace_inventory(agent.root());
    let project = crate::prompt::project_instruction(agent.root()).map(|(_, text)| crate::tools::clip(&text, 4_000));
    let project = project.as_deref();
    let configured =
        agent.settings.system_custom.as_deref().filter(|text| !text.trim().is_empty()).map(|text| crate::tools::clip(text, 4_000));
    let configured = configured.as_deref();
    let mut messages = vec![Message::user_text(prompt(objective, existing, files, project, configured))];
    let schema = schema();
    let structured = agent.provider.supports_structured_outputs();
    let output_cap = if agent.provider.is_local() { 1_024 } else { 2_048 };
    let cancel = agent.ctx.cancel.clone();
    for attempt in 0..2 {
        let req = Request {
            system: "You are Eviq's internal persistent-task planner. You do not modify files. Produce a small, non-overlapping, dependency-correct execution plan and follow the JSON output contract exactly.".into(),
            messages: messages.clone(),
            tools: Vec::new(),
            max_tokens: agent.settings.max_tokens.clamp(768, output_cap),
            thinking_budget: None,
            temperature: Some(0.1),
            require_tool: false,
            stop_at_fence: false,
            server_stop_sentinel: false,
            context_window: Some(agent.settings.context),
            response_schema: structured.then(|| schema.clone()),
        };
        let mut sink = |_: crate::message::Delta| {};
        let done = agent.provider.complete(&req, &mut sink, &cancel).await?;
        agent.session.record(crate::session::Record::Usage { u: done.usage })?;
        let text = done.message.text();
        match parse(&text) {
            Ok(tasks) => return Ok(tasks),
            Err(error) if attempt == 0 => {
                messages.push(done.message);
                messages.push(Message::user_text(format!(
                    "The previous planner output was rejected by deterministic validation: {error}. Return only the corrected JSON object, preserving the same dependency rules."
                )));
            }
            Err(error) => bail!("planner output was invalid after one correction: {error}"),
        }
    }
    unreachable!()
}

/// Exact user-facing rendering of the queued plan, including briefs, because approval is the trust boundary.
pub(crate) fn render(tasks: &[PlannedTask]) -> String {
    let mut out = String::new();
    for (index, task) in tasks.iter().enumerate() {
        let deps = if task.depends_on.is_empty() {
            String::new()
        } else {
            format!(" after {}", task.depends_on.iter().map(usize::to_string).collect::<Vec<_>>().join(","))
        };
        let _ = writeln!(out, "{}. {}{}", index + 1, task.title, deps);
        for line in task.brief.lines() {
            let _ = writeln!(out, "   {line}");
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_valid_dependency_graph() {
        let tasks = parse(
            r#"{"tasks":[
              {"title":"inspect api","brief":"Inspect the API and report exact ownership.","verification":"exact ownership is reported","depends_on":[]},
              {"title":"implement client","brief":"Implement the client after the API report.","verification":"tests pass","depends_on":[1]}
            ]}"#,
        )
        .unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].depends_on, vec![1]);
        assert!(render(&tasks).contains("2. implement client after 1"));
        assert!(render(&tasks).contains("Verification: tests pass"));
    }

    #[test]
    fn extracts_json_from_a_fence_but_rejects_bad_dependencies() {
        let text = "Here is the plan:\n```json\n{\"tasks\":[{\"title\":\"one\",\"brief\":\"do one\",\"verification\":\"one is done\",\"depends_on\":[]}]}\n```";
        assert_eq!(parse(text).unwrap()[0].title, "one");
        for bad in [
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","depends_on":[0]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","depends_on":[1]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","depends_on":[2]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done"}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"done","depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","depends_on":[]}],"note":"extra"}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","depends_on":[]},{"title":"one","brief":"duplicate","verification":"duplicate is done","depends_on":[]}]}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bounds_count_and_control_characters() {
        let many = (1..=9)
            .map(|i| format!(r#"{{"title":"task {i}","brief":"brief {i}","verification":"task {i} is checked","depends_on":[]}}"#))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse(&format!(r#"{{"tasks":[{many}]}}"#)).is_err());
        assert!(
            parse(
                "{\"tasks\":[{\"title\":\"bad\\u0000title\",\"brief\":\"brief\",\"verification\":\"checked output\",\"depends_on\":[]}]}"
            )
            .is_err()
        );
        assert!(
            parse(
                "{\"tasks\":[{\"title\":\"title\",\"brief\":\"bad\\u0000brief\",\"verification\":\"checked output\",\"depends_on\":[]}]}"
            )
            .is_err()
        );
    }
}
