//! Lets the user restyle the desktop app by asking. The agent picks from a fixed set of options;
//! the app applies them as a layer the user can undo or reset. No CSS, markup or code passes
//! through here, and the app's own files are never edited.

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::{Ctx, Effect, Outcome, Tool, spec};
use crate::message::ToolSpec;

/// Every setting and the values it takes. The app holds the same table.
const OPTIONS: &[(&str, &[&str])] = &[
    ("theme", &["mono", "ember", "graphite", "paper", "forest", "violet"]),
    ("scheme", &["system", "dark", "light"]),
    ("composer", &["soft", "pill", "boxed", "line", "glass"]),
    ("corners", &["sharp", "soft", "round"]),
    ("density", &["compact", "cozy", "roomy"]),
    ("text", &["small", "medium", "large"]),
    ("width", &["narrow", "normal", "wide"]),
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
            "Change how the Eviq app itself looks when the user asks (\"I don't like this input box\", \"bigger text\", \
             \"make it less round\"). Pass only the settings to change. It applies at once and the user gets Undo. \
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
            let said =
                changes.iter().map(|(key, value)| format!("{key}: {}", value.as_str().unwrap_or("yes"))).collect::<Vec<_>>().join(", ");
            crate::desktop::emit(&json!({ "type": "look", "changes": changes }));
            Ok(Outcome::ok(format!("Applied ({said}). The user sees it now and can undo it."), format!("look: {said}")))
        })
    }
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
    fn the_schema_lists_every_setting() {
        let schema = Appearance.spec().schema;
        for (name, _) in OPTIONS {
            assert!(schema["properties"][name]["enum"].is_array(), "{name}");
        }
    }
}
