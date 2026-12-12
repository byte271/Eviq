//! Small models misname tools and arguments in predictable ways. Each call is repaired against
//! the tool's own schema before it runs and before it is recorded, so the model sees (and learns
//! from) the corrected call. Repairs never guess between two candidates: ambiguity is left alone
//! and the tool reports it.

use serde_json::{Map, Value};

use super::Toolbox;

const NAMES: &[(&str, &[&str])] = &[
    ("read", &["read_file", "readfile", "cat", "view", "open", "open_file", "view_file", "read_files"]),
    ("write", &["write_file", "create_file", "create", "save", "save_file", "new_file"]),
    ("edit", &["edit_file", "str_replace", "replace", "apply_edit", "modify", "patch", "str_replace_editor"]),
    ("shell", &["bash", "sh", "run", "exec", "execute", "terminal", "run_command", "command", "cmd", "run_shell"]),
    ("grep", &["search", "rg", "ripgrep", "grep_search", "search_code", "find_in_files"]),
    ("find", &["glob", "ls", "list", "list_files", "list_dir", "find_files", "file_search"]),
    ("fetch", &["fetch_url", "web_fetch", "browse", "curl", "get_url", "open_url"]),
];

const KEYS: &[(&str, &[&str])] = &[
    ("path", &["file", "filename", "file_path", "filepath", "file_name", "target", "dir", "directory"]),
    ("command", &["cmd", "script", "bash", "shell", "code"]),
    ("pattern", &["query", "regex", "search", "term", "expr"]),
    ("old", &["old_str", "old_string", "old_text", "search_text", "find", "from"]),
    ("new", &["new_str", "new_string", "new_text", "replacement", "replace", "to"]),
    ("content", &["contents", "text", "data", "body", "file_text"]),
    ("url", &["link", "href", "uri"]),
];

impl Toolbox {
    /// Returns the canonical tool name and repaired arguments, plus a note per repair.
    pub fn repair(&self, name: &str, input: Value) -> (String, Value, Vec<String>) {
        let mut notes = Vec::new();
        let name = match self.resolve(name) {
            Some(n) if n != name => {
                notes.push(format!("tool `{name}` → `{n}`"));
                n
            }
            _ => name.to_string(),
        };
        let mut input = match input {
            Value::String(s) => match serde_json::from_str::<Value>(&s) {
                Ok(v @ Value::Object(_)) => {
                    notes.push("arguments were a JSON string".into());
                    v
                }
                _ => Value::String(s),
            },
            Value::Null => Value::Object(Map::new()),
            v => v,
        };
        let Some(tool) = self.get(&name) else { return (name, input, notes) };
        let schema = tool.spec().schema;
        let Some(props) = schema.get("properties").and_then(Value::as_object) else { return (name, input, notes) };
        let Value::Object(args) = &mut input else { return (name, input, notes) };

        if name == "edit" {
            if !args.contains_key("edits") {
                for container in ["edit", "operations", "changes"] {
                    if let Some(v) = args.remove(container) {
                        args.insert("edits".into(), v);
                        notes.push(format!("`{container}` → `edits`"));
                        break;
                    }
                }
            }
            if !args.contains_key("edits") {
                move_unique_alias(args, "old", &["old_str", "old_string", "old_text", "search_text"]);
                move_unique_alias(args, "new", &["new_str", "new_string", "new_text", "replacement", "replacement_text"]);
                if args.contains_key("start_anchor") && args.contains_key("end_anchor") && args.contains_key("text") {
                    let mut op = Map::new();
                    op.insert("range".into(), Value::Array(vec![args.remove("start_anchor").unwrap(), args.remove("end_anchor").unwrap()]));
                    op.insert("text".into(), args.remove("text").unwrap());
                    args.insert("edits".into(), Value::Array(vec![Value::Object(op)]));
                    notes.push("flat anchored edit → edit operation".into());
                } else {
                    if args.contains_key("old") && !args.contains_key("new") && args.contains_key("text") {
                        let text = args.remove("text").unwrap();
                        args.insert("new".into(), text);
                        notes.push("flat replacement text → `new`".into());
                    }
                    if args.contains_key("old") && args.contains_key("new") {
                        let mut op = Map::new();
                        op.insert("old".into(), args.remove("old").unwrap());
                        op.insert("new".into(), args.remove("new").unwrap());
                        if let Some(all) = args.remove("all") {
                            op.insert("all".into(), all);
                        }
                        args.insert("edits".into(), Value::Array(vec![Value::Object(op)]));
                        notes.push("flat exact edit → edit operation".into());
                    }
                }
            }
            normalize_edit_ops(args, &mut notes);
        }
        for (canon, aliases) in KEYS {
            if !props.contains_key(*canon) || args.contains_key(*canon) {
                continue;
            }
            let hits: Vec<&str> = aliases.iter().copied().filter(|a| !props.contains_key(*a) && args.contains_key(*a)).collect();
            if let [alias] = hits[..] {
                let v = args.remove(alias).unwrap();
                args.insert(canon.to_string(), v);
                notes.push(format!("`{alias}` → `{canon}`"));
            }
        }
        let required = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
        let dropped: Vec<_> = args
            .iter()
            .filter_map(|(key, value)| {
                if required.contains(&key.as_str()) {
                    return None;
                }
                let property = props.get(key)?;
                if value.is_null() {
                    Some((key.clone(), "optional null dropped"))
                } else if schema_type(property) == Some("array") && matches!(value, Value::String(s) if s.trim().is_empty()) {
                    Some((key.clone(), "empty array placeholder dropped"))
                } else {
                    None
                }
            })
            .collect();
        for (key, note) in dropped {
            args.remove(&key);
            notes.push(format!("{note} for `{key}`"));
        }
        for (key, v) in args.iter_mut() {
            let Some(ty) = props.get(key).and_then(schema_type) else { continue };
            if let Some(fixed) = coerce(v, ty) {
                notes.push(format!("`{key}` as {ty}"));
                *v = fixed;
            }
        }
        if name == "edit" && !args.contains_key("edits") && args.contains_key("old") && args.contains_key("new") {
            let mut op = Map::new();
            op.insert("old".into(), args.remove("old").unwrap());
            op.insert("new".into(), args.remove("new").unwrap());
            if let Some(all) = args.remove("all") {
                op.insert("all".into(), all);
            }
            args.insert("edits".into(), Value::Array(vec![Value::Object(op)]));
            notes.push("flat exact edit → edit operation".into());
        }
        if name == "edit" {
            normalize_edit_ops(args, &mut notes);
        }
        (name, input, notes)
    }

    fn resolve(&self, name: &str) -> Option<String> {
        if self.get(name).is_some() {
            return Some(name.to_string());
        }
        let key = name.trim().rsplit(['.', ':', '/']).next().unwrap_or(name).to_ascii_lowercase().replace('-', "_");
        let names: Vec<String> = self.tools.iter().map(|t| t.spec().name).collect();
        if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(&key)) {
            return Some(n.clone());
        }
        if let Some((n, _)) = NAMES.iter().find(|(_, a)| a.contains(&key.as_str()))
            && names.iter().any(|x| x == n)
        {
            return Some(n.to_string());
        }
        let close: Vec<&String> = names.iter().filter(|n| distance(n, &key) <= 1 + n.len() / 6).collect();
        match close[..] {
            [n] => Some(n.clone()),
            _ => None,
        }
    }
}

fn move_unique_alias(op: &mut Map<String, Value>, canon: &str, aliases: &[&str]) -> bool {
    if op.contains_key(canon) {
        return false;
    }
    let hits: Vec<&str> = aliases.iter().copied().filter(|a| op.contains_key(*a)).collect();
    let [alias] = hits[..] else { return false };
    let v = op.remove(alias).unwrap();
    op.insert(canon.into(), v);
    true
}

/// Models often know the edit concept but use the argument names of another agent inside the
/// operation object. Repair only unambiguous aliases; malformed or ambiguous operations are left
/// for the tool's explicit error so the model can correct them on the next turn.
fn normalize_edit_ops(args: &mut Map<String, Value>, notes: &mut Vec<String>) {
    let Some(mut edits) = args.get("edits").cloned() else { return };
    if edits.is_object() {
        edits = Value::Array(vec![edits]);
        notes.push("single edit object → edits array".into());
    }
    let Value::Array(items) = &mut edits else {
        args.insert("edits".into(), edits);
        return;
    };
    let mut changed = false;
    for item in items {
        let Value::Object(op) = item else { continue };
        changed |= move_unique_alias(op, "old", &["old_str", "old_string", "old_text", "search", "find", "from"]);
        changed |= move_unique_alias(op, "new", &["new_str", "new_string", "new_text", "replacement", "replace", "to"]);
        changed |= move_unique_alias(op, "text", &["content", "textReplacement", "replacement_text", "insert_text"]);
        changed |= move_unique_alias(op, "after", &["insert_after", "after_anchor"]);
        if op.contains_key("old")
            && !op.contains_key("new")
            && !op.contains_key("range")
            && !op.contains_key("after")
            && op.contains_key("text")
        {
            let text = op.remove("text").unwrap();
            op.insert("new".into(), text);
            changed = true;
        }
        if !op.contains_key("range") && op.contains_key("start_anchor") && op.contains_key("end_anchor") {
            let start = op.remove("start_anchor").unwrap();
            let end = op.remove("end_anchor").unwrap();
            op.insert("range".into(), Value::Array(vec![start, end]));
            changed = true;
        }
    }
    if changed {
        notes.push("edit operation aliases repaired".into());
    }
    args.insert("edits".into(), edits);
}

fn schema_type(property: &Value) -> Option<&str> {
    match property.get("type")? {
        Value::String(ty) => Some(ty),
        Value::Array(types) => types.iter().filter_map(Value::as_str).find(|ty| *ty != "null"),
        _ => None,
    }
}

fn coerce(v: &Value, ty: &str) -> Option<Value> {
    match (ty, v) {
        ("integer", Value::String(s)) => s.trim().parse::<i64>().ok().map(Value::from),
        ("integer", Value::Number(n)) if n.is_f64() => n.as_f64().filter(|f| f.fract() == 0.0).map(|f| Value::from(f as i64)),
        ("number", Value::String(s)) => s.trim().parse::<f64>().ok().map(Value::from),
        ("boolean", Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(Value::Bool(true)),
            "false" | "no" | "0" => Some(Value::Bool(false)),
            _ => None,
        },
        ("array", Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(a @ Value::Array(_)) => Some(a),
            _ => Some(Value::Array(vec![v.clone()])),
        },
        ("string", Value::Number(_) | Value::Bool(_)) => Some(Value::String(v.to_string())),
        _ => None,
    }
}

/// Edit distance where swapping two adjacent letters counts once (optimal string alignment).
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    d[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn repairs_names_keys_and_types() {
        let tb = Toolbox::standard();
        let (n, v, notes) = tb.repair("read_file", json!({"file_path": "a.rs", "offset": "10"}));
        assert_eq!(n, "read");
        assert_eq!(v, json!({"path": "a.rs", "offset": 10}));
        assert_eq!(notes.len(), 3);
        assert_eq!(tb.repair("functions.Bash", json!({"cmd": "ls"})).0, "shell");
        let (_, flat, _) = tb.repair("edit", json!({"path": "a.py", "old": "bad", "new": "good"}));
        assert_eq!(flat["edits"][0]["old"], "bad");
        assert_eq!(flat["edits"][0]["new"], "good");
        let (_, ranged, _) = tb.repair("edit", json!({"path": "a.py", "start_anchor": "2:abc", "end_anchor": "3:def", "text": "good"}));
        assert_eq!(ranged["edits"][0]["range"][0], "2:abc");
        assert_eq!(ranged["edits"][0]["range"][1], "3:def");
        assert_eq!(ranged["edits"][0]["text"], "good");
        let (_, nested, _) = tb.repair("edit", json!({"path": "a.py", "edits": [{"old_string": "bad", "new_string": "good"}]}));
        assert_eq!(nested["edits"][0]["old"], "bad");
        assert_eq!(nested["edits"][0]["new"], "good");
        let (_, replacement_text, _) = tb.repair("edit", json!({"path": "a.py", "edits": [{"old": "bad", "text": "good"}]}));
        assert_eq!(replacement_text["edits"][0]["old"], "bad");
        assert_eq!(replacement_text["edits"][0]["new"], "good");
        assert!(replacement_text["edits"][0].get("text").is_none());
        let (_, flat_replacement_text, _) = tb.repair("edit", json!({"path": "a.py", "old_str": "bad", "text": "good"}));
        assert_eq!(flat_replacement_text["edits"][0]["old"], "bad");
        assert_eq!(flat_replacement_text["edits"][0]["new"], "good");
        let (_, single, _) = tb.repair("edit", json!({"path": "a.py", "edits": {"old_str": "bad", "new_str": "good"}}));
        assert_eq!(single["edits"][0]["old"], "bad");
        assert_eq!(single["edits"][0]["new"], "good");
        let (_, flat_alias, _) = tb.repair("edit", json!({"path": "a.py", "old_str": "bad", "new_str": "good"}));
        assert_eq!(flat_alias["edits"][0]["old"], "bad");
        assert_eq!(flat_alias["edits"][0]["new"], "good");
        assert!(!flat_alias.as_object().unwrap().contains_key("old"));
        assert_eq!(tb.repair("grpe", json!({})).0, "grep");
        assert_eq!(tb.repair("shell", json!("{\"command\":\"ls\"}")).1, json!({"command": "ls"}));
        let (_, v, _) = tb.repair("grep", json!({"query": "x", "ignore_case": "true"}));
        assert_eq!(v, json!({"pattern": "x", "ignore_case": true}));
    }

    #[test]
    fn leaves_correct_and_ambiguous_calls_alone() {
        let tb = Toolbox::standard();
        let (n, v, notes) = tb.repair("read", json!({"path": "a"}));
        assert_eq!((n.as_str(), v, notes.len()), ("read", json!({"path": "a"}), 0));
        let (_, v, _) = tb.repair("read", json!({"file": "a", "filename": "b"}));
        assert_eq!(v, json!({"file": "a", "filename": "b"}));
        assert_eq!(tb.repair("frobnicate", json!({})).0, "frobnicate");
    }

    #[test]
    fn drops_optional_nulls_and_empty_array_placeholders_but_keeps_required_nulls() {
        let tb = Toolbox::standard();
        let (_, optional_null, _) = tb.repair("read", json!({"path": "a.txt", "offset": null}));
        assert_eq!(optional_null, json!({"path": "a.txt"}));
        let (_, required_null, _) = tb.repair("read", json!({"path": null}));
        assert_eq!(required_null, json!({"path": null}));

        let (_, placeholder, _) = tb.repair("shell", json!({"command": "ls", "commands": ""}));
        assert_eq!(placeholder, json!({"command": "ls"}));
    }

    #[test]
    fn parses_json_string_arrays_before_wrapping_bare_strings() {
        let tb = Toolbox::standard();
        let (_, parsed, _) = tb.repair("shell", json!({"command": "ls", "commands": "[\"pwd\", \"git status\"]"}));
        assert_eq!(parsed["commands"], json!(["pwd", "git status"]));

        let (_, wrapped, _) = tb.repair("shell", json!({"command": "ls", "commands": "pwd"}));
        assert_eq!(wrapped["commands"], json!(["pwd"]));
    }

    #[test]
    fn schema_type_arrays_use_the_first_non_null_type_for_coercion() {
        let first = json!({"type": ["string", "null"]});
        let null_first = json!({"type": ["null", "integer"]});
        assert_eq!(schema_type(&first), Some("string"));
        assert_eq!(coerce(&json!(42), schema_type(&first).unwrap()), Some(json!("42")));
        assert_eq!(schema_type(&null_first), Some("integer"));
        assert_eq!(coerce(&json!("42"), schema_type(&null_first).unwrap()), Some(json!(42)));
    }
}
