use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};

use crate::anchor::{self, Op};
use crate::tools::{Effect, open_read_path, read_open_file};

pub(super) struct Workspace<'a> {
    pub root: &'a Path,
    pub small: bool,
}

pub(super) fn card(
    id: u64,
    tool: &str,
    input: &Value,
    effect: Effect,
    workspace: Workspace<'_>,
    risk: Option<&str>,
    remember: bool,
) -> Value {
    let Workspace { root, small } = workspace;
    let commands = crate::policy::shell_commands(input);
    let command = match tool {
        "shell" => commands.join("\n"),
        "web_search" => input["query"].as_str().unwrap_or_default().to_string(),
        "computer" if input["action"] == "batch" => serde_json::to_string_pretty(&input["steps"]).unwrap_or_default(),
        "computer" | "host_computer" if input["action"] == "invoke" => {
            format!(
                "{} {} {:?}",
                input["operation"].as_str().unwrap_or(""),
                input["role"].as_str().unwrap_or(""),
                input["name"].as_str().unwrap_or("")
            )
        }
        "computer" | "host_computer" if input["action"] == "type" => {
            let text: String = input["text"].as_str().unwrap_or("").chars().take(400).collect();
            format!("{} {:?}\n{text}", input["role"].as_str().unwrap_or(""), input["name"].as_str().unwrap_or(""))
        }
        "computer" | "host_computer" if input["action"] == "set" => {
            format!("{} {:?} = {}", input["role"].as_str().unwrap_or(""), input["name"].as_str().unwrap_or(""), input["value"])
        }
        "computer" | "host_computer" if input["action"] == "read" => {
            format!("{} {:?}", input["role"].as_str().unwrap_or(""), input["name"].as_str().unwrap_or(""))
        }
        "computer" if input["action"] == "click" => format!("click at {}, {}", input["x"], input["y"]),
        "computer" if input["action"] == "key" => format!("key {}", input["key"].as_str().unwrap_or("")),
        _ => String::new(),
    };
    let files = input["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).chain(input["path"].as_str());
    let files = files
        .map(|path| {
            let full = root.join(path);
            let relative = full.strip_prefix(root).unwrap_or(&full);
            json!({ "path": relative, "full_path": full })
        })
        .collect::<Vec<_>>();
    let path = files.first().and_then(|f| f["path"].as_str()).unwrap_or("the requested file");
    let change = (tool == "edit").then(|| edit_preview(root, input, small)).flatten();
    let edits = input["edits"].as_array().map_or(0, |ops| if small { ops.len().min(1) } else { ops.len() });
    let description = match (tool, &change) {
        ("edit", Some(change)) => change.description(path),
        ("edit", None) => format!("Apply {} to {path}.", count(edits, "edit")),
        ("write", _) => format!("Write the supplied contents to {path}."),
        ("apply_patch", _) => format!("Apply a patch to {}.", count(files.len(), "file")),
        ("revert", _) => format!("Restore {} to an earlier workspace checkpoint.", count(files.len(), "file")),
        ("shell", _) => format!("Run {} in this workspace.", count(commands.len(), "shell command")),
        ("read" | "find" | "grep" | "outline", _) => format!("Inspect {path}."),
        ("task", _) => "Start a delegated agent task.".into(),
        ("computer", _) => format!(
            "Run {} in the isolated desktop{}.",
            input["action"].as_str().unwrap_or("an action"),
            input["app"].as_str().map_or_else(String::new, |app| format!(" for {app}"))
        ),
        ("host_computer", _) if input["action"] == "tree" => {
            "Read accessibility labels from the permitted real desktop app and share them with the selected model.".into()
        }
        ("host_computer", _) if input["action"] == "read" => {
            "Read this element's text from the permitted real desktop app and share it with the selected model.".into()
        }
        ("host_computer", _) if input["action"] == "type" => "Enter this text into a field of the permitted real desktop app.".into(),
        ("host_computer", _) if input["action"] == "set" => "Change this value in the permitted real desktop app.".into(),
        ("host_computer", _) => "Press this control in the permitted real desktop app.".into(),
        ("browser", _) if input["action"] == "login" => "Fill the saved sign-in credentials in the browser.".into(),
        ("browser", _) => format!("Run the browser action: {}.", input["action"].as_str().unwrap_or("unspecified")),
        ("fetch", _) => "Download content from the supplied URL.".into(),
        ("web_search", _) => "Send this query to the web search service (TinyFish unless Brave, Tavily or SearXNG is configured).".into(),
        _ => format!("Run the {tool} tool."),
    };
    let (level, detail) = match (tool, effect, risk) {
        (
            _,
            _,
            Some(
                reason @ ("Can overwrite disk data or change the partition table."
                | "Formats a filesystem, which can erase disk data."
                | "Can stop or restart services or the operating system."),
            ),
        ) => ("Critical", reason),
        (_, _, Some(reason)) => ("High", reason),
        ("browser", _, _) if input["action"] == "login" => ("High", "Uses saved credentials. Approval is required each time."),
        ("host_computer", _, _) => ("High", "Real desktop access can disclose private data or change the permitted application."),
        ("shell" | "computer" | "task", _, _) => ("High", "Executes code or directs another agent or application to act."),
        ("read" | "find" | "grep" | "outline", Effect::Exec, _) => ("Medium", "Reads outside the workspace."),
        (_, Effect::Exec, _) => ("High", "Runs an external action or changes protected configuration."),
        (_, Effect::Write, _) => ("Medium", "Changes workspace files."),
        (_, Effect::Read, _) => ("Low", "Inspects data without changing files."),
    };
    let network = if tool == "web_search" {
        "Connects to the search service and may open up to three result pages.".into()
    } else if let Some(url) = input["url"].as_str() {
        match input["fallback_url"].as_str().filter(|_| tool == "browser") {
            Some(fallback) => format!("{url} (alternative after verification timeout: {fallback})"),
            None => url.into(),
        }
    } else if input["network"] == true {
        "Additional network access requested".into()
    } else if tool == "browser" {
        "The application may initiate connections".into()
    } else {
        "No additional network access requested".into()
    };
    json!({
        "type": "approval", "id": id, "title": format!("Review {tool}"), "command": command, "description": description,
        "reason": input["reason"].as_str(),
        "risk": level, "risk_detail": detail, "files": files, "network": network,
        "preview": change.map(|change| change.lines), "remember": remember
    })
}

fn count(n: usize, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

struct EditPreview {
    removed: usize,
    added: usize,
    lines: Vec<String>,
}

impl EditPreview {
    fn description(&self, path: &str) -> String {
        match (self.removed, self.added) {
            (0, 0) => format!("Leave {path} unchanged."),
            (0, n) => format!("Insert {} in {path}.", count(n, "line")),
            (n, 0) => format!("Remove {} from {path}.", count(n, "line")),
            (n, m) if n == m => format!("Replace {} in {path}.", count(n, "line")),
            (n, m) => format!("Replace {} with {} in {path}.", count(n, "line"), count(m, "line")),
        }
    }
}

fn edit_preview(root: &Path, input: &Value, small: bool) -> Option<EditPreview> {
    let path = Path::new(input["path"].as_str()?);
    if !path.is_absolute() || !path.starts_with(root) {
        return None;
    }
    let mut ops: Vec<Op> = serde_json::from_value(input["edits"].clone()).ok()?;
    if small {
        ops.truncate(1);
    }
    for op in &mut ops {
        let text = match op {
            Op::Replace { text, .. } | Op::Insert { text, .. } => text,
            Op::Exact { new, .. } => new,
        };
        *text = anchor::strip_display_prefixes(text);
    }
    let before = String::from_utf8(read_open_file(&open_read_path(path).ok()?, 256 * 1024).ok()?).ok()?;
    let after = anchor::apply(&before, &ops).ok()?.text;
    let diff = TextDiff::configure().timeout(Duration::from_millis(50)).diff_lines(before.as_str(), after.as_str());
    let mut lines = Vec::new();
    let (mut removed, mut added) = (0, 0);
    for change in diff.iter_all_changes() {
        let prefix = match change.tag() {
            ChangeTag::Equal => continue,
            ChangeTag::Delete => {
                removed += 1;
                '-'
            }
            ChangeTag::Insert => {
                added += 1;
                '+'
            }
        };
        if lines.len() < 16 {
            let text = change.value().trim_end_matches(['\r', '\n']);
            let clipped: String = text.chars().take(240).collect();
            lines.push(format!("{prefix} {clipped}{}", if clipped.len() < text.len() { "…" } else { "" }));
        }
    }
    if removed + added > lines.len() {
        lines.push(format!("  … {} more", removed + added - lines.len()));
    }
    Some(EditPreview { removed, added, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_review_shows_the_query_and_network_access() {
        let review = card(
            1,
            "web_search",
            &json!({"query": "Swift release notes"}),
            Effect::Exec,
            Workspace { root: Path::new("."), small: true },
            None,
            false,
        );
        assert_eq!(review["command"], "Swift release notes");
        assert_eq!(
            review["description"],
            "Send this query to the web search service (TinyFish unless Brave, Tavily or SearXNG is configured)."
        );
        assert!(review["network"].as_str().unwrap().contains("search service"));
    }

    #[test]
    fn proposed_edit_describes_and_previews_the_actual_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("notes.txt");
        std::fs::write(&file, "Heading\nStatus: draft\n").unwrap();
        let card = card(
            1,
            "edit",
            &json!({"path": file, "edits": [{"old": "Status: draft", "new": "Status: ready"}]}),
            Effect::Write,
            Workspace { root: &root, small: false },
            None,
            true,
        );
        assert_eq!(card["description"], "Replace 1 line in notes.txt.");
        assert_eq!(card["files"][0], json!({"path": "notes.txt", "full_path": file}));
        assert_eq!(card["risk"], "Medium");
        assert_eq!(card["preview"], json!(["- Status: draft", "+ Status: ready"]));
        assert_eq!(std::fs::read_to_string(file).unwrap(), "Heading\nStatus: draft\n");
    }
}
