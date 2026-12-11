use std::collections::BTreeSet;

use serde_json::{Value, json};

/// A complete tool call a small model serialized as JSON text instead of using the tool-call
/// channel. Only unambiguous core tool shapes are recovered.
fn completed_json_object(text: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut string = false;
    let mut escape = false;
    for (i, c) in text.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if string {
            if c == '\\' {
                escape = true;
            } else if c == '"' {
                string = false;
            }
            continue;
        }
        match c {
            '"' => string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.pop() != Some(c) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(text[..i + c.len_utf8()].to_string());
                }
            }
            _ => {}
        }
    }
    if string || stack.is_empty() || stack.len() > 8 {
        return None;
    }
    let mut out = text.to_string();
    out.extend(stack.iter().rev());
    Some(out)
}

pub(super) fn control_line(line: &str) -> &str {
    let line = line.trim();
    line.strip_prefix('[').and_then(|x| x.strip_suffix(']')).map(str::trim).unwrap_or(line)
}

pub(super) fn displayed_plain_action(text: &str) -> Option<(String, Value)> {
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let bare = control_line(line);
        let name = if let Some(x) = bare.strip_prefix("ACTION:") {
            x.trim()
        } else if let Some(x) = bare.strip_prefix("ACTION ") {
            x.trim()
        } else if bare.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("action:")) {
            bare[7..].trim()
        } else if bare.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("action ")) {
            bare[6..].trim()
        } else {
            continue;
        };
        if !matches!(name, "read" | "write" | "edit" | "shell" | "grep" | "find" | "recall" | "tasks" | "jobs") {
            continue;
        }
        let rest = &lines[i + 1..];
        let field = |key: &str| {
            rest.iter().find_map(|l| control_line(l).strip_prefix(key).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
        };
        if name == "edit" {
            let path = field("PATH:")?;
            let clean = |body: &[&str]| {
                let mut body = body;
                if body.first().is_some_and(|l| l.trim().starts_with("```")) {
                    body = &body[1..];
                }
                if body.last().is_some_and(|l| l.trim().starts_with("```")) {
                    body = &body[..body.len() - 1];
                }
                body.join("\n")
            };
            if let Some(match_line) = field("MATCH:") {
                let match_line = match_line.trim().trim_matches('`').trim().to_string();
                let new_pos = rest.iter().position(|l| matches!(control_line(l), "NEW" | "NEW:" | "NEW <<<"))?;
                let new_body = &rest[new_pos + 1..];
                let new_end = new_body.iter().position(|l| {
                    let t = control_line(l);
                    t == ">>>" || t == "<<<" || t == "EVIQ_DONE"
                })?;
                let new = clean(&new_body[..new_end]);
                return Some((name.into(), json!({"path": path, "match_line": match_line, "new": new})));
            }
            let old_pos = rest.iter().position(|l| matches!(control_line(l), "OLD" | "OLD:" | "OLD <<<"))?;
            let after_old = &rest[old_pos + 1..];
            let old_end = after_old.iter().position(|l| matches!(control_line(l), ">>>" | "<<<" | "NEW" | "NEW:" | "NEW <<<"))?;
            let old = clean(&after_old[..old_end]);
            let marker = control_line(after_old[old_end]);
            let after_marker = &after_old[old_end + 1..];
            let new_body = if matches!(marker, ">>>" | "<<<") {
                if let Some(pos) = after_marker.iter().position(|l| matches!(control_line(l), "NEW" | "NEW:" | "NEW <<<")) {
                    &after_marker[pos + 1..]
                } else {
                    after_marker
                }
            } else {
                after_marker
            };
            let closings: Vec<usize> =
                new_body.iter().enumerate().filter_map(|(pos, l)| (control_line(l) == ">>>").then_some(pos)).collect();
            let mut explicit_end = closings.last().copied();
            let following_edits: Vec<usize> = new_body
                .iter()
                .enumerate()
                .filter_map(|(pos, l)| {
                    control_line(l)
                        .strip_prefix("ACTION:")
                        .or_else(|| control_line(l).strip_prefix("ACTION "))
                        .is_some_and(|name| name.trim() == "edit")
                        .then_some(pos)
                })
                .collect();
            for edit in following_edits.into_iter().filter(|edit| explicit_end.is_some_and(|last| *edit < last)) {
                let last = explicit_end.unwrap();
                let after = &new_body[edit + 1..];
                let has_edit_fields =
                    after.iter().any(|l| matches!(control_line(l), "OLD" | "OLD:" | "OLD <<<" | "NEW" | "NEW:" | "NEW <<<"));
                let edit_close = after.iter().position(|l| control_line(l).starts_with("PATH:")).and_then(|path| {
                    let old = path + 1 + after[path + 1..].iter().position(|l| matches!(control_line(l), "OLD" | "OLD:" | "OLD <<<"))?;
                    let old_close = old + 1 + after[old + 1..].iter().position(|l| control_line(l) == ">>>")?;
                    let new = old_close
                        + 1
                        + after[old_close + 1..].iter().position(|l| matches!(control_line(l), "NEW" | "NEW:" | "NEW <<<"))?;
                    let new_close = new + 1 + after[new + 1..].iter().position(|l| control_line(l) == ">>>")?;
                    Some(edit + 1 + new_close)
                });
                if edit_close.is_some() || has_edit_fields {
                    if let Some(first) = closings.iter().copied().find(|pos| *pos < edit) {
                        // A real edit action after a closing marker is concatenated output, however
                        // much diagnosis text sits between the two blocks. Only the first action is
                        // valid in this protocol, so apply it and ignore the rest.
                        explicit_end = Some(first);
                    } else {
                        let close = edit_close?;
                        if close == last {
                            return None;
                        }
                    }
                    break;
                }
            }
            let recovered_end = new_body.iter().position(|l| {
                let t = control_line(l);
                t == "<<<"
                    || matches!(t, "NEW" | "NEW <<<" | "Cause" | "Trace")
                    || t.strip_prefix("ACTION:").or_else(|| t.strip_prefix("ACTION ")).is_some_and(|name| {
                        matches!(name.trim(), "read" | "write" | "edit" | "shell" | "grep" | "find" | "recall" | "tasks" | "jobs")
                    })
                    || t.starts_with("Expectation:")
                    || t.starts_with("Requirements:")
                    || t.starts_with("Cause:")
                    || t.starts_with("Trace:")
                    || t == "Fix"
                    || t.starts_with("Fix:")
            });
            let new_end = explicit_end.or(recovered_end)?;
            let new = clean(&new_body[..new_end]);
            return Some((name.into(), json!({"path": path, "edits": [{"old": old, "new": new}]})));
        }
        if name == "recall" {
            if let Some(id) = field("TOOL_ID:") {
                let offset = field("OFFSET:").map(|offset| offset.parse::<u64>()).transpose().ok()?.unwrap_or(0);
                return Some((name.into(), json!({"tool_id": id, "offset": offset})));
            }
            return Some((name.into(), json!({"query": field("QUERY:")?})));
        }
        if name == "jobs" {
            // Job actions have no body. Bound their control fields at the next action so a
            // concatenated later action cannot supply this invocation's id, pattern or kill flag.
            let end = rest
                .iter()
                .position(|l| {
                    let bare = control_line(l);
                    bare.strip_prefix("ACTION:").is_some()
                        || bare.strip_prefix("ACTION ").is_some()
                        || bare.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("action:"))
                        || bare.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("action "))
                })
                .unwrap_or(rest.len());
            let action_rest = &rest[..end];
            let job_field = |key: &str| {
                action_rest
                    .iter()
                    .find_map(|l| control_line(l).strip_prefix(key).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
            };
            let mut input = serde_json::Map::new();
            if let Some(id) = job_field("ID:").and_then(|v| v.parse::<u64>().ok()) {
                input.insert("id".into(), json!(id));
            }
            if let Some(wait) = job_field("WAIT:").and_then(|v| v.parse::<u64>().ok()) {
                input.insert("wait".into(), json!(wait));
            }
            if job_field("KILL:").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1")) {
                input.insert("kill".into(), json!(true));
            }
            if job_field("KEEP:").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1")) {
                input.insert("keep".into(), json!(true));
            }
            if let Some(pattern) = job_field("PATTERN:") {
                input.insert("pattern".into(), Value::String(pattern));
            }
            return Some((name.into(), Value::Object(input)));
        }
        if name == "tasks" {
            // Task actions have no body, so their fields end at the next action marker. Without
            // that boundary a missing field can be read from a concatenated later action and then
            // applied to this action's id.
            let end = rest
                .iter()
                .position(|l| {
                    let bare = control_line(l);
                    bare.strip_prefix("ACTION:").is_some()
                        || bare.strip_prefix("ACTION ").is_some()
                        || bare.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("action:"))
                        || bare.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("action "))
                })
                .unwrap_or(rest.len());
            let action_rest = &rest[..end];
            let task_field = |key: &str| {
                action_rest
                    .iter()
                    .find_map(|l| control_line(l).strip_prefix(key).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
            };
            let action = task_field("OP:").unwrap_or_else(|| "status".into()).to_ascii_lowercase();
            let mut input = serde_json::Map::new();
            input.insert("action".into(), Value::String(action.clone()));
            if let Some(status) = task_field("STATUS:") {
                input.insert("status".into(), Value::String(status.to_ascii_lowercase()));
            } else if action == "status" {
                return None;
            }
            if let Some(title) = task_field("TITLE:") {
                input.insert("title".into(), Value::String(title));
            }
            if let Some(id) = task_field("ID:").and_then(|v| v.parse::<u64>().ok()) {
                input.insert("id".into(), json!(id));
            } else if action == "status" {
                return None;
            }
            return Some((name.into(), Value::Object(input)));
        }
        if name == "read" {
            return Some((name.into(), json!({"path": field("PATH:")?})));
        }
        if name == "shell" {
            // Shell actions have no body. Bound their optional control fields at the next action so a
            // concatenated later action cannot supply this invocation's stop condition.
            let end = rest
                .iter()
                .position(|l| {
                    let bare = control_line(l);
                    bare.strip_prefix("ACTION:").is_some()
                        || bare.strip_prefix("ACTION ").is_some()
                        || bare.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("action:"))
                        || bare.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("action "))
                })
                .unwrap_or(rest.len());
            let action_rest = &rest[..end];
            let shell_field = |key: &str| {
                action_rest
                    .iter()
                    .find_map(|l| control_line(l).strip_prefix(key).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
            };
            let mut commands = action_rest
                .iter()
                .filter_map(|l| control_line(l).strip_prefix("COMMAND:").map(str::trim).filter(|v| !v.is_empty()).map(str::to_string))
                .collect::<Vec<_>>();
            let mut seen = BTreeSet::new();
            commands.retain(|command| seen.insert(command.clone()));
            let mut input = serde_json::Map::new();
            match commands.as_slice() {
                [] => return None,
                [command] => {
                    input.insert("command".into(), Value::String(command.clone()));
                }
                _ => {
                    input.insert("commands".into(), json!(commands));
                }
            }
            if let Some(stop) = shell_field("STOP_ON:") {
                input.insert("stop_on".into(), Value::String(stop));
            }
            if shell_field("BACKGROUND:").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1")) {
                input.insert("background".into(), json!(true));
            }
            if shell_field("KEEP:").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1")) {
                input.insert("keep".into(), json!(true));
            }
            return Some((name.into(), Value::Object(input)));
        }
    }
    None
}

pub(super) fn has_plain_action_marker(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        line.strip_prefix("ACTION:")
            .or_else(|| line.strip_prefix("ACTION "))
            .is_some_and(|name| matches!(name.trim(), "read" | "write" | "edit" | "shell" | "grep" | "find" | "recall" | "tasks" | "jobs"))
    })
}

pub(crate) fn displayed_tool_call(text: &str) -> Option<(String, Value)> {
    if let Some(action) = displayed_plain_action(text) {
        return Some(action);
    }
    let trimmed = text.trim();
    for (i, line) in trimmed.lines().enumerate() {
        let Some(raw_name) = line.strip_prefix("Tool:") else { continue };
        let name = raw_name.trim().trim_matches('`');
        if !matches!(name, "read" | "write" | "edit" | "shell" | "grep" | "find" | "recall" | "tasks" | "jobs") {
            continue;
        }
        let rest = trimmed.lines().skip(i + 1).collect::<Vec<_>>().join("\n");
        let rest = rest.trim();
        if rest.starts_with('{') {
            let completed = completed_json_object(rest)?;
            let input: Value = serde_json::from_str(&completed).ok()?;
            input.as_object()?;
            return Some((name.to_string(), input));
        }
        if name == "read" && !rest.is_empty() {
            return Some((name.to_string(), json!({"path": rest})));
        }
    }
    let start = trimmed.find('{')?;
    let completed = completed_json_object(&trimmed[start..])?;
    let value: Value = serde_json::from_str(&completed).ok()?;
    let obj = value.as_object()?;
    if let Some(name) = obj.get("name").or_else(|| obj.get("tool")).and_then(Value::as_str) {
        if !matches!(name, "read" | "write" | "edit" | "shell" | "grep" | "find" | "recall" | "tasks" | "jobs") {
            return None;
        }
        let input = obj.get("arguments").or_else(|| obj.get("input")).or_else(|| obj.get("parameters"))?;
        input.as_object()?;
        return Some((name.to_string(), input.clone()));
    }
    if obj.contains_key("edits") && obj.contains_key("path") {
        return Some(("edit".into(), value));
    }
    if obj.contains_key("command") {
        return Some(("shell".into(), value));
    }
    None
}

/// The single shell block a small model emitted instead of a shell tool call. Multi-command or
/// ambiguous output is left for the model rather than guessed.
pub(super) fn displayed_shell_command(text: &str) -> Option<String> {
    let blocks: Vec<String> = text
        .split("```")
        .skip(1)
        .step_by(2)
        .filter_map(|b| b.split_once('\n'))
        .filter(|(lang, _)| matches!(lang.trim(), "" | "sh" | "bash" | "shell" | "console"))
        .map(|(_, body)| body.trim().to_string())
        .filter(|body| !body.is_empty())
        .collect();
    if blocks.len() != 1 {
        return None;
    }
    let body = blocks[0].trim();
    static PSEUDO: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)^(?:shell\s+)?command\s*:\s*["']([^"']+)["']\s*$"#).unwrap());
    let command = PSEUDO.captures(body).map_or_else(|| body.to_string(), |c| c[1].to_string());
    (!command.trim().is_empty() && !command.contains('\n')).then_some(command)
}
