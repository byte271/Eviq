//! Effects-based permission policy.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::{Effect, host, is_read_only};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Reads and (rewindable) writes run freely; shell commands ask unless provably read-only.
    Guarded,
    /// Every write and every non-read-only command asks.
    Ask,
    /// Nothing asks.
    Auto,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Ask,
}

pub struct Policy {
    pub mode: Mode,
    /// Command prefixes approved for this session or in user config, e.g. `cargo test`.
    pub commands: BTreeSet<String>,
    /// Write tools approved for the rest of the session in `ask` mode.
    pub tools: BTreeSet<String>,
}

impl Policy {
    pub fn new(mode: Mode, commands: impl IntoIterator<Item = String>) -> Self {
        Self { mode, commands: commands.into_iter().collect(), tools: BTreeSet::new() }
    }

    pub fn check(&self, tool: &str, effect: Effect, input: &Value) -> Verdict {
        match (self.mode, effect) {
            (Mode::Auto, _) | (_, Effect::Read) => Verdict::Allow,
            (Mode::Guarded, Effect::Write) => Verdict::Allow,
            (Mode::Ask, Effect::Write) if self.tools.contains(tool) => Verdict::Allow,
            (Mode::Ask, Effect::Write) => Verdict::Ask,
            (_, Effect::Exec) if tool == "shell" => {
                let cmd = input.get("command").and_then(Value::as_str).unwrap_or("");
                if is_read_only(cmd) || self.command_allowed(cmd) { Verdict::Allow } else { Verdict::Ask }
            }
            (_, Effect::Exec) if self.tools.contains(&rule(tool, input)) => Verdict::Allow,
            (_, Effect::Exec) => Verdict::Ask,
        }
    }

    fn command_allowed(&self, cmd: &str) -> bool {
        let simple = !["&&", "||", ";", "|", "`", "$(", ">", "<", "\n", "&"].iter().any(|t| cmd.contains(t));
        self.commands.contains(cmd) || (simple && self.commands.iter().any(|p| cmd.starts_with(&format!("{p} "))))
    }

    /// Remembers an approval so equivalent calls stop asking for the rest of the session.
    pub fn remember(&mut self, tool: &str, effect: Effect, input: &Value) -> Option<String> {
        match effect {
            Effect::Exec if tool == "shell" => {
                let cmd = input.get("command").and_then(Value::as_str).unwrap_or("");
                let rule = prefix(cmd).unwrap_or_else(|| cmd.to_string());
                self.commands.insert(rule.clone());
                Some(rule)
            }
            Effect::Write | Effect::Exec => {
                let rule = rule(tool, input);
                self.tools.insert(rule.clone());
                Some(rule)
            }
            Effect::Read => None,
        }
    }
}

/// What an "always" approval of a non-shell tool covers: fetches are approved per host.
pub fn rule(tool: &str, input: &Value) -> String {
    match tool {
        "fetch" => format!("fetch {}", host(input.get("url").and_then(Value::as_str).unwrap_or(""))),
        _ => tool.to_string(),
    }
}

/// Programs that run arbitrary code given as arguments, so approving the program alone means
/// approving everything.
const RUNNERS: [&str; 14] =
    ["bash", "sh", "zsh", "python", "python3", "node", "deno", "bun", "ruby", "perl", "env", "sudo", "xargs", "eval"];

/// The program plus its subcommand, e.g. `cargo test` or `npm run`, never arguments.
pub fn prefix(cmd: &str) -> Option<String> {
    let words: Vec<&str> =
        cmd.split_whitespace().take_while(|w| !w.starts_with('-') && !w.contains(['/', '.', '=', '\'', '"'])).take(2).collect();
    let needs_sub = words.first().is_some_and(|w| RUNNERS.contains(w));
    (!words.is_empty() && (words.len() == 2 || !needs_sub)).then(|| words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn modes() {
        let p = Policy::new(Mode::Guarded, ["cargo test".to_string()]);
        assert_eq!(p.check("edit", Effect::Write, &json!({})), Verdict::Allow);
        assert_eq!(p.check("shell", Effect::Exec, &json!({"command": "git status"})), Verdict::Allow);
        assert_eq!(p.check("shell", Effect::Exec, &json!({"command": "cargo test -q"})), Verdict::Allow);
        assert_eq!(p.check("shell", Effect::Exec, &json!({"command": "cargo test; rm -rf /"})), Verdict::Ask);
        assert_eq!(p.check("shell", Effect::Exec, &json!({"command": "cargo testx"})), Verdict::Ask);
        let ask = Policy::new(Mode::Ask, []);
        assert_eq!(ask.check("edit", Effect::Write, &json!({})), Verdict::Ask);
        assert_eq!(Policy::new(Mode::Auto, []).check("shell", Effect::Exec, &json!({"command": "rm x"})), Verdict::Allow);
        let mut p = Policy::new(Mode::Guarded, []);
        assert_eq!(p.check("gh__create_issue", Effect::Exec, &json!({})), Verdict::Ask, "non-shell exec never looks read-only");
        let docs = json!({"url": "https://docs.rs/x"});
        assert_eq!(p.remember("fetch", Effect::Exec, &docs).as_deref(), Some("fetch docs.rs"));
        assert_eq!(p.check("fetch", Effect::Exec, &json!({"url": "https://docs.rs/y"})), Verdict::Allow);
        assert_eq!(p.check("fetch", Effect::Exec, &json!({"url": "https://evil.test/"})), Verdict::Ask);
    }

    #[test]
    fn prefixes_never_include_arguments() {
        assert_eq!(prefix("cargo test --all").as_deref(), Some("cargo test"));
        assert_eq!(prefix("npm run build").as_deref(), Some("npm run"));
        assert_eq!(prefix("./script.sh"), None);
        assert_eq!(prefix("python3 x.py"), None);
        assert_eq!(prefix("python3 -c 'evil()'"), None);
        assert_eq!(prefix("make").as_deref(), Some("make"));
    }
}
