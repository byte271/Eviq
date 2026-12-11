//! Lets the user restyle the desktop app by asking. The agent picks from a fixed set of options;
//! the app applies them as a layer the user can undo or reset. No CSS, markup or code passes
//! through here, and the app's own files are never edited.

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::{Ctx, Effect, Outcome, Tool, spec};
use crate::message::ToolSpec;

/// Every setting and the values it takes, the shipped one first. The app holds the same table.
const OPTIONS: &[(&str, &[&str])] = &[
    ("theme", &["mono", "ember", "graphite", "paper", "forest", "violet"]),
    ("scheme", &["dark", "system", "light"]),
    ("composer", &["soft", "pill", "boxed", "line", "glass"]),
    ("corners", &["soft", "sharp", "round"]),
    ("density", &["cozy", "compact", "roomy"]),
    ("text", &["medium", "small", "large"]),
    ("width", &["normal", "narrow", "wide"]),
    ("bubbles", &["pill", "square", "plain"]),
    ("mascot", &["on", "off"]),
    ("motion", &["full", "calm", "off"]),
];

pub struct Appearance;

/// Keeps the settings that name a known option and value. `accent` takes `#rrggbb` or `default`.
fn checked(input: &Value) -> Result<Map<String, Value>> {
    let Some(asked) = input.as_object().filter(|map| !map.is_empty()) else { bail!("name at least one setting to change") };
    let mut changes = Map::new();
    for (key, value) in asked {
        let value = value.as_str().unwrap_or_default();
        let known = match OPTIONS.iter().find(|(name, _)| name == key) {
            Some((_, values)) => values.contains(&value),
            None if key == "accent" => {
                value == "default" || (value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit()))
            }
            None if key == "reset" => {
                changes.insert("reset".into(), json!(true));
                continue;
            }
            None => bail!("there is no `{key}` setting; the settings are {}", names()),
        };
        if !known {
            bail!("`{key}` cannot be `{value}`");
        }
        changes.insert(key.clone(), json!(value));
    }
    Ok(changes)
}

fn names() -> String {
    OPTIONS.iter().map(|(name, _)| *name).chain(["accent", "reset"]).collect::<Vec<_>>().join(", ")
}

impl Tool for Appearance {
    fn spec(&self) -> ToolSpec {
        let mut properties: Map<String, Value> =
            OPTIONS.iter().map(|(name, values)| ((*name).to_string(), json!({"type": "string", "enum": values}))).collect();
        properties.insert("accent".into(), json!({"type": "string", "description": "#rrggbb, or default"}));
        properties.insert("reset".into(), json!({"type": "boolean", "description": "Back to how Eviq ships"}));
        spec(
            "appearance",
            "Change how the Eviq app itself looks. The user is typing to you inside Eviq, so \"this input box\", \
             \"the text\", \"the corners\", \"this window\" mean Eviq's own screen unless they name something in \
             the project: call this, do not look in the project. Asked to change something without saying how, pick \
             a different value. Pass only the settings to change. It applies at once and the user gets Undo. \
             composer is the message box: soft (default), pill, boxed, line (underline only), glass. \
             This restyles Eviq, not the user's project; never edit Eviq's files for such a request.",
            json!({"type": "object", "properties": properties}),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        let keys: Vec<&str> = input.as_object().map(|map| map.keys().map(String::as_str).collect()).unwrap_or_default();
        format!("appearance ({})", keys.join(", "))
    }

    fn run<'a>(&'a self, input: Value, _: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let changes = checked(&input)?;
            let said = apply(&changes)?;
            crate::desktop::emit(&json!({ "type": "look", "changes": changes }));
            Ok(Outcome::ok(
                format!("Applied ({said}). The user sees it now and can undo it. Do not change it again."),
                format!("look: {said}"),
            ))
        })
    }
}

/// What the app looks like now, as it told us with the prompt and as changed since.
static NOW: std::sync::Mutex<std::collections::BTreeMap<String, String>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Takes the app's word for its current look. Anything it does not name is as shipped.
pub fn seen(look: &std::collections::BTreeMap<String, String>) {
    let mut now = NOW.lock().unwrap();
    now.clear();
    now.extend(
        look.iter()
            .filter(|(key, value)| value.len() <= 16 && (*key == "accent" || OPTIONS.iter().any(|(name, _)| name == key)))
            .map(|(k, v)| (k.clone(), v.clone())),
    );
}

fn current(now: &std::collections::BTreeMap<String, String>, key: &str) -> String {
    let shipped = OPTIONS.iter().find(|(name, _)| *name == key).map_or("default", |(_, values)| values[0]);
    now.get(key).cloned().unwrap_or_else(|| shipped.to_string())
}

/// Records the change and words it as "setting: before to after". A call that would leave the
/// app exactly as it is fails with what else there is, so the model does not report a change
/// the user cannot see.
fn apply(changes: &Map<String, Value>) -> Result<String> {
    let mut now = NOW.lock().unwrap();
    if changes.get("reset") == Some(&Value::Bool(true)) {
        now.clear();
    }
    let mut said = Vec::new();
    for (key, value) in changes {
        let Some(value) = value.as_str() else {
            said.push("everything back to how Eviq ships".to_string());
            continue;
        };
        let before = current(&now, key);
        if before != value {
            said.push(format!("{key}: {before} to {value}"));
        }
    }
    if said.is_empty() {
        let other = changes
            .keys()
            .filter_map(|key| {
                let (_, values) = OPTIONS.iter().find(|(name, _)| name == key)?;
                let rest: Vec<&str> = values.iter().copied().filter(|value| *value != current(&now, key)).collect();
                Some(format!("{key} is already {}; the others are {}", current(&now, key), rest.join(", ")))
            })
            .collect::<Vec<_>>()
            .join(". ");
        anyhow::bail!("Nothing would change. {other}. Pick one of those.");
    }
    for (key, value) in changes {
        if let Some(value) = value.as_str() {
            now.insert(key.clone(), value.to_string());
        }
    }
    Ok(said.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_settings_and_values_pass() {
        let ok = checked(&json!({"composer": "boxed", "accent": "#3b82f6"})).unwrap();
        assert_eq!(ok["composer"], "boxed");
        assert_eq!(ok["accent"], "#3b82f6");
        assert!(checked(&json!({"reset": true})).unwrap()["reset"] == true);
        for bad in [
            json!({}),
            json!({"composer": "url(https://x.test/a.png)"}),
            json!({"css": ".composer{display:none}"}),
            json!({"accent": "red;background:url(x)"}),
            json!({"accent": "#12345"}),
            json!({"text": 14}),
        ] {
            assert!(checked(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_change_to_what_is_already_there_is_refused_with_the_alternatives() {
        seen(&[("composer".to_string(), "pill".to_string())].into());
        let same = apply(&checked(&json!({"composer": "pill"})).unwrap()).unwrap_err().to_string();
        assert!(same.contains("already pill") && same.contains("boxed") && !same.contains("pill, "), "{same}");
        let said = apply(&checked(&json!({"composer": "boxed", "corners": "soft"})).unwrap()).unwrap();
        assert_eq!(said, "composer: pill to boxed");
        seen(&Default::default());
        assert!(apply(&checked(&json!({"composer": "soft"})).unwrap()).is_err());
    }

    #[test]
    fn the_schema_lists_every_setting() {
        let schema = Appearance.spec().schema;
        for (name, _) in OPTIONS {
            assert!(schema["properties"][name]["enum"].is_array(), "{name}");
        }
    }
}
