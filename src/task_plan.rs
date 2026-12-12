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
const MAX_WRITES: usize = 24;
const MAX_WRITE_CHARS: usize = 240;
const MAX_CHECK_FILES: usize = 24;
const MAX_EXACT_CHARS: usize = 8_192;
const MAX_SHELL_CHARS: usize = 600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlannedTask {
    pub title: String,
    pub brief: String,
    /// Workspace-relative paths this task owns. File entries are exact; directory entries end in `/` and cover descendants; empty means read-only.
    pub writes: Vec<String>,
    /// Deterministic evidence executed by the runner, independent of worker or reviewer judgment.
    pub checks: crate::tasks::Checks,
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
                        "verification": {"type": "string", "maxLength": 600, "description": "Human-readable concrete evidence the worker must produce"},
                        "writes": {
                            "type": "array",
                            "maxItems": MAX_WRITES,
                            "uniqueItems": true,
                            "items": {"type": "string", "maxLength": MAX_WRITE_CHARS},
                            "description": "Narrowest workspace-relative write ownership; file entries are exact, directory entries end in / and cover descendants, [] means read-only"
                        },
                        "checks": {
                            "type": "object",
                            "properties": {
                                "files": {
                                    "type": "array",
                                    "maxItems": MAX_CHECK_FILES,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "path": {"type": "string", "maxLength": MAX_WRITE_CHARS},
                                            "exact": {"type": "string", "maxLength": MAX_EXACT_CHARS}
                                        },
                                        "required": ["path", "exact"],
                                        "additionalProperties": false
                                    },
                                    "description": "Exact expected file contents compared byte-for-byte after merge"
                                },
                                "shell": {"type": "string", "maxLength": MAX_SHELL_CHARS, "description": "Sandboxed shell command that must exit zero after merge only when exact file checks are insufficient; empty string when exact checks suffice"}
                            },
                            "required": ["files", "shell"],
                            "additionalProperties": false
                        },
                        "depends_on": {
                            "type": "array",
                            "items": {"type": "integer", "minimum": 1},
                            "uniqueItems": true,
                            "description": "1-based positions of earlier tasks in this same list; use [] when independent"
                        }
                    },
                    "required": ["title", "brief", "verification", "writes", "checks", "depends_on"],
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

fn normalized_writes(value: &Value, position: usize) -> Result<Vec<String>> {
    let items = value.as_array().with_context(|| format!("task {position} field `writes` is not an array"))?;
    if items.len() > MAX_WRITES {
        bail!("task {position} declares more than {MAX_WRITES} write paths");
    }
    let mut out = Vec::new();
    for item in items {
        let raw = item.as_str().with_context(|| format!("task {position} has a non-string write path"))?;
        if raw.chars().count() > MAX_WRITE_CHARS {
            bail!("task {position} write path is longer than {MAX_WRITE_CHARS} characters");
        }
        let path = crate::tasks::normalize_write_scope(raw, &format!("task {position} write path"))?;
        if out.contains(&path) {
            bail!("task {position} duplicates write path `{path}`");
        }
        out.push(path);
    }
    Ok(out)
}

fn normalized_exact(raw: &str, position: usize) -> Result<String> {
    if raw.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')) {
        bail!("task {position} exact file check contains control characters");
    }
    if raw.chars().count() > MAX_EXACT_CHARS {
        bail!("task {position} exact file check is longer than {MAX_EXACT_CHARS} characters");
    }
    Ok(raw.to_string())
}

fn normalized_shell(raw: &str, position: usize) -> Result<String> {
    if raw.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')) {
        bail!("task {position} shell check contains control characters");
    }
    let shell = raw.replace("\r\n", "\n").replace('\r', "\n").trim().to_string();
    if shell.chars().count() > MAX_SHELL_CHARS {
        bail!("task {position} shell check is longer than {MAX_SHELL_CHARS} characters");
    }
    Ok(shell)
}

fn normalized_checks(value: &Value, position: usize) -> Result<crate::tasks::Checks> {
    let object = value.as_object().with_context(|| format!("task {position} field `checks` is not an object"))?;
    for key in object.keys() {
        if !matches!(key.as_str(), "files" | "shell") {
            bail!("task {position} checks has unexpected field `{key}`");
        }
    }
    let raw_files = object.get("files").with_context(|| format!("task {position} checks is missing array field `files`"))?;
    let raw_files = raw_files.as_array().with_context(|| format!("task {position} checks field `files` is not an array"))?;
    if raw_files.len() > MAX_CHECK_FILES {
        bail!("task {position} declares more than {MAX_CHECK_FILES} exact file checks");
    }
    let mut files = Vec::new();
    for item in raw_files {
        let object = item.as_object().with_context(|| format!("task {position} has a non-object exact file check"))?;
        for key in object.keys() {
            if !matches!(key.as_str(), "path" | "exact") {
                bail!("task {position} exact file check has unexpected field `{key}`");
            }
        }
        let raw_path = object
            .get("path")
            .and_then(Value::as_str)
            .with_context(|| format!("task {position} exact file check is missing string field `path`"))?;
        if raw_path.trim_end().ends_with('/') {
            bail!("task {position} exact file check path must be a file, not a directory");
        }
        let path = crate::tasks::normalize_workspace_path(raw_path, &format!("task {position} exact file check path"))?;
        if path == "." {
            bail!("task {position} exact file check path cannot be the workspace root");
        }
        let exact = normalized_exact(
            object
                .get("exact")
                .and_then(Value::as_str)
                .with_context(|| format!("task {position} exact file check is missing string field `exact`"))?,
            position,
        )?;
        if files.iter().any(|file: &crate::tasks::FileCheck| file.path == path) {
            bail!("task {position} duplicates exact file check `{path}`");
        }
        files.push(crate::tasks::FileCheck { path, exact });
    }
    let shell = normalized_shell(
        object.get("shell").and_then(Value::as_str).with_context(|| format!("task {position} checks is missing string field `shell`"))?,
        position,
    )?;
    Ok(crate::tasks::Checks { files, shell })
}

fn scope_covers_scope(scope: &str, other: &str) -> bool {
    scope == "." || if scope.ends_with('/') { other.starts_with(scope) } else { scope == other }
}

fn scopes_overlap(a: &str, b: &str) -> bool {
    let file_blocks = |file: &str, other: &str| !file.ends_with('/') && other.starts_with(&format!("{file}/"));
    scope_covers_scope(a, b)
        || scope_covers_scope(b, a)
        // A file and directory cannot coexist at the same filesystem path even though neither
        // ownership scope textually contains the other. The same type conflict applies to any
        // descendant below a path owned as a file.
        || a.trim_end_matches('/') == b.trim_end_matches('/')
        || file_blocks(a, b)
        || file_blocks(b, a)
}

fn depends_transitively(tasks: &[PlannedTask], task: usize, dependency: usize) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![task];
    while let Some(at) = stack.pop() {
        if !seen.insert(at) {
            continue;
        }
        for dep in &tasks[at].depends_on {
            if *dep == dependency {
                return true;
            }
            stack.push(*dep - 1);
        }
    }
    false
}

fn validate_write_ownership(tasks: &[PlannedTask]) -> Result<()> {
    for later in 0..tasks.len() {
        for earlier in 0..later {
            let overlap = tasks[later].writes.iter().any(|a| tasks[earlier].writes.iter().any(|b| scopes_overlap(a, b)));
            if overlap && !depends_transitively(tasks, later, earlier + 1) {
                bail!("tasks {} and {} have overlapping write scopes but no dependency ordering", earlier + 1, later + 1);
            }
        }
    }
    Ok(())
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
        let writes =
            normalized_writes(object.get("writes").with_context(|| format!("task {position} is missing array field `writes`"))?, position)?;
        let checks = normalized_checks(
            object.get("checks").with_context(|| format!("task {position} is missing object field `checks`"))?,
            position,
        )?;
        if !writes.is_empty() && checks.is_empty() {
            bail!("task {position} writes files but declares no deterministic check");
        }
        if !writes.is_empty()
            && let Some(file) = checks.files.iter().find(|file| !crate::tasks::path_in_write_scope(&file.path, &writes))
        {
            bail!("task {position} exact file check `{}` is outside its approved write scope", file.path);
        }
        let brief = format!("{brief}\nVerification: {}", verification.trim().replace('\n', " "));
        let brief = normalized_brief(&brief, position, "brief")?;
        if !titles.insert(title.to_ascii_lowercase()) {
            bail!("duplicate planned task title `{title}`");
        }
        for key in object.keys() {
            if !matches!(key.as_str(), "title" | "brief" | "verification" | "writes" | "checks" | "depends_on") {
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
        out.push(PlannedTask { title, brief, writes, checks, depends_on });
    }
    validate_write_ownership(&out)?;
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
         Each worker sees only its own task brief, not this planning conversation, so `brief` must be self-contained for an agent with file and shell tools: goal, relevant files or areas, constraints, and execution steps, not human GUI or editor actions; normally one to three sentences and under 600 characters. Put concrete acceptance evidence in the separate `verification` field, preserving exact requirements instead of weakening words like `exactly` into `contains`. Declare the narrowest `writes` ownership as workspace-relative paths: file entries are exact files, directory entries must end in `/` and cover only descendants, and `[]` means read-only. Every task that writes files must also declare deterministic `checks`: use exact file contents for files the task must produce and a short read-only shell command only for behavior/tests when exact contents are not enough. When a task creates exactly one file, use that same file path in `writes` and the exact file check; when `writes` is a directory ending in `/`, exact check paths must include filenames below it; if converting an existing file into a directory, include both the exact old file path and the new trailing-slash directory in `writes`. If exact file checks fully verify the output, `shell` must be the empty string; never invent a shell command merely to fill the field. Shell checks are validation only: they may produce ignored build artifacts but must not create, edit, delete or repair task output. A dependent worker receives the merged workspace plus a bounded exact excerpt of completed dependency output, but that excerpt can be truncated or unavailable, so critical structured dependency output must still be a named workspace artifact or restated in the dependent brief.\n\
         Split work only when ownership is genuinely separable; use one task for a small or tightly coupled objective. Prefer independent tasks that can run in parallel. Independent tasks must never overlap write ownership; when overlapping work is unavoidable, order it with dependencies. Dependencies use 1-based positions of earlier tasks in the same returned list; the first task always has `depends_on: []`. Return at most {MAX_PLANNED_TASKS} tasks.\n\
         Input JSON:\n```json\n{}\n```\n\
         Output shape exactly: `{{\"tasks\":[{{\"title\":\"short label\",\"brief\":\"complete worker instruction\",\"verification\":\"concrete evidence\",\"writes\":[\"owned/path\"],\"checks\":{{\"files\":[{{\"path\":\"owned/path\",\"exact\":\"expected bytes\"}}],\"shell\":\"\"}},\"depends_on\":[]}}]}}`. Every task object must include `title`, `brief`, `verification`, `writes`, `checks` and `depends_on`; no other fields. Replace every placeholder string with task-specific content. Return only that JSON object. No markdown, explanation, or extra text.",
        serde_json::to_string_pretty(&input).unwrap_or_else(|_| input.to_string())
    )
}

/// Proposes a validated task graph. One exact retry is allowed because providers without grammar
/// enforcement can wrap or slightly malformed-shape otherwise useful output; malformed output is
/// never repaired into semantics Eviq cannot verify.
pub(crate) async fn propose(agent: &mut Agent, objective: &str, existing: &[crate::tasks::Task]) -> Result<Vec<PlannedTask>> {
    let files = workspace_inventory(agent.root());
    let instructions = agent.settings.ecosystem.instructions(agent.root());
    let project = (!instructions.is_empty())
        .then(|| crate::tools::clip(&instructions.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("\n\n"), 4_000));
    let project = project.as_deref();
    let configured =
        agent.settings.system_custom.as_deref().filter(|text| !text.trim().is_empty()).map(|text| crate::tools::clip(text, 4_000));
    let configured = configured.as_deref();
    let mut messages = vec![Message::user_text(prompt(objective, existing, files, project, configured))];
    let schema = schema();
    let structured = agent.provider.supports_structured_outputs();
    let output_cap = 4_096;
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
        let writes = if task.writes.is_empty() { "(read-only)".into() } else { task.writes.join(", ") };
        let _ = writeln!(out, "   writes: {writes}");
        for file in &task.checks.files {
            let _ = writeln!(out, "   check: exact {} = {:?}", file.path, file.exact);
        }
        if !task.checks.shell.trim().is_empty() {
            let _ = writeln!(out, "   check: shell `{}`", task.checks.shell.trim());
        }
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
              {"title":"inspect api","brief":"Inspect the API and report exact ownership.","verification":"exact ownership is reported","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]},
              {"title":"implement client","brief":"Implement the client after the API report.","verification":"tests pass","writes":["src/client.rs"],"checks":{"files":[],"shell":"cargo test client"},"depends_on":[1]}
            ]}"#,
        )
        .unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].depends_on, vec![1]);
        assert_eq!(tasks[1].writes, vec!["src/client.rs"]);
        assert_eq!(tasks[1].checks.shell, "cargo test client");
        let shown = render(&tasks);
        assert!(shown.contains("2. implement client after 1"), "{shown}");
        assert!(shown.contains("Verification: tests pass"), "{shown}");
        assert!(shown.contains("writes: src/client.rs"), "{shown}");
        assert!(shown.contains("check: shell `cargo test client`"), "{shown}");
    }

    #[test]
    fn extracts_json_from_a_fence_but_rejects_bad_dependencies() {
        let text = "Here is the plan:\n```json\n{\"tasks\":[{\"title\":\"one\",\"brief\":\"do one\",\"verification\":\"one is done\",\"writes\":[],\"checks\":{\"files\":[],\"shell\":\"\"},\"depends_on\":[]}]}\n```";
        assert_eq!(parse(text).unwrap()[0].title, "one");
        for bad in [
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[0]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[1]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[2]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","writes":[],"checks":{"files":[],"shell":""}}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]}],"note":"extra"}"#,
            r#"{"tasks":[{"title":"one","brief":"do one","verification":"one is done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]},{"title":"one","brief":"duplicate","verification":"duplicate is done","writes":[],"checks":{"files":[],"shell":""},"depends_on":[]}]}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn validates_write_scope_and_deterministic_checks() {
        let good = r#"{"tasks":[{"title":"write beta","brief":"Write beta exactly.","verification":"beta.txt is exactly beta","writes":["beta.txt"],"checks":{"files":[{"path":"beta.txt","exact":"beta"}],"shell":""},"depends_on":[]}]}"#;
        let tasks = parse(good).unwrap();
        assert_eq!(tasks[0].checks.files[0].exact, "beta");
        assert!(render(&tasks).contains("check: exact beta.txt = \"beta\""));

        for bad in [
            r#"{"tasks":[{"title":"write","brief":"write output","verification":"output is checked","writes":["../x"],"checks":{"files":[],"shell":"true"},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"write","brief":"write output","verification":"output is checked","writes":["/tmp/x"],"checks":{"files":[],"shell":"true"},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"write","brief":"write output","verification":"output is checked","writes":["x.txt"],"checks":{"files":[],"shell":""},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"write","brief":"write output","verification":"output is checked","writes":["x.txt"],"checks":{"files":[{"path":"../x","exact":"x"}],"shell":""},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"write","brief":"write output","verification":"output is checked","writes":["x.txt"],"checks":{"files":[{"path":"dir/","exact":"x"}],"shell":""},"depends_on":[]}]}"#,
            r#"{"tasks":[{"title":"write","brief":"write output","verification":"output is checked","writes":["x.txt"],"checks":{"files":[{"path":"z.txt","exact":"x"}],"shell":""},"depends_on":[]}]}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn overlapping_independent_write_scopes_are_rejected() {
        let overlap = r#"{"tasks":[
          {"title":"write a","brief":"write a","verification":"a is exact","writes":["src/"],"checks":{"files":[],"shell":"test -f src/a"},"depends_on":[]},
          {"title":"write b","brief":"write b","verification":"b is exact","writes":["src/b.txt"],"checks":{"files":[],"shell":"test -f src/b.txt"},"depends_on":[]}
        ]}"#;
        assert!(parse(overlap).is_err());
        let type_conflict = r#"{"tasks":[
          {"title":"write file","brief":"write file","verification":"file is exact","writes":["src"],"checks":{"files":[],"shell":"test -f src"},"depends_on":[]},
          {"title":"write child","brief":"write child","verification":"child is exact","writes":["src/"],"checks":{"files":[],"shell":"test -d src"},"depends_on":[]}
        ]}"#;
        assert!(parse(type_conflict).is_err());
        let descendant_conflict = r#"{"tasks":[
          {"title":"write file","brief":"write file","verification":"file is exact","writes":["src"],"checks":{"files":[],"shell":"test -f src"},"depends_on":[]},
          {"title":"write child","brief":"write child","verification":"child is exact","writes":["src/child.txt"],"checks":{"files":[],"shell":"test -f src/child.txt"},"depends_on":[]}
        ]}"#;
        assert!(parse(descendant_conflict).is_err());
        let ordered = r#"{"tasks":[
          {"title":"write a","brief":"write a","verification":"a is exact","writes":["src/"],"checks":{"files":[],"shell":"test -f src/a"},"depends_on":[]},
          {"title":"write b","brief":"write b","verification":"b is exact","writes":["src/b.txt"],"checks":{"files":[],"shell":"test -f src/b.txt"},"depends_on":[1]}
        ]}"#;
        assert!(parse(ordered).is_ok(), "{}", parse(ordered).unwrap_err());
        let transitive = r#"{"tasks":[
          {"title":"write a","brief":"write a","verification":"a is exact","writes":["src/"],"checks":{"files":[],"shell":"test -f src/a"},"depends_on":[]},
          {"title":"prepare b","brief":"prepare b","verification":"b is prepared","writes":["build/"],"checks":{"files":[],"shell":"test -d build"},"depends_on":[1]},
          {"title":"write c","brief":"write c","verification":"c is exact","writes":["src/c.txt"],"checks":{"files":[],"shell":"test -f src/c.txt"},"depends_on":[2]}
        ]}"#;
        assert!(parse(transitive).is_ok(), "{}", parse(transitive).unwrap_err());
    }

    #[test]
    fn bounds_count_and_control_characters() {
        let many = (1..=9)
            .map(|i| {
                format!(
                    r#"{{"title":"task {i}","brief":"brief {i}","verification":"task {i} is checked","writes":[],"checks":{{"files":[],"shell":""}},"depends_on":[]}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse(&format!(r#"{{"tasks":[{many}]}}"#)).is_err());
        assert!(
            parse(
                "{\"tasks\":[{\"title\":\"bad\\u0000title\",\"brief\":\"brief\",\"verification\":\"checked output\",\"writes\":[],\"checks\":{\"files\":[],\"shell\":\"\"},\"depends_on\":[]}]}"
            )
            .is_err()
        );
        assert!(
            parse(
                "{\"tasks\":[{\"title\":\"title\",\"brief\":\"bad\\u0000brief\",\"verification\":\"checked output\",\"writes\":[],\"checks\":{\"files\":[],\"shell\":\"\"},\"depends_on\":[]}]}"
            )
            .is_err()
        );
    }
}
