//! `diagnostics`: runs the project's own type checker and returns located errors and warnings.

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, spec};
use crate::message::ToolSpec;

const MAX_LINES: usize = 200;

pub struct Diagnostics;

/// The checker for the first project marker found at the workspace root.
fn checker(cx: &Ctx) -> Option<&'static str> {
    let has = |f: &str| cx.root.join(f).exists();
    if has("Cargo.toml") {
        Some("cargo check --all-targets --message-format=short 2>&1")
    } else if has("tsconfig.json") {
        Some("npx --no-install tsc --noEmit --pretty false 2>&1")
    } else if has("go.mod") {
        Some("go vet ./... 2>&1")
    } else if has("pyproject.toml") || has("setup.py") || has("requirements.txt") {
        Some("(if command -v pyright >/dev/null; then pyright; else python3 -m compileall -q .; fi) 2>&1")
    } else {
        None
    }
}

/// Keeps lines that point at a source location, which is what the model acts on.
fn located(out: &str) -> Vec<&str> {
    static LOC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"[\w./-]+\.\w+[:(]\d+").unwrap());
    out.lines().filter(|l| LOC.is_match(l)).collect()
}

impl Tool for Diagnostics {
    fn spec(&self) -> ToolSpec {
        spec(
            "diagnostics",
            "Type-check the whole project with its own checker (cargo check, tsc, go vet, pyright) and list \
             errors and warnings as file:line locations. Use after edits instead of guessing the command.",
            json!({"type": "object", "properties": {}}),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, _: &Value) -> String {
        "diagnostics".into()
    }

    fn run<'a>(&'a self, _: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let Some(cmd) = checker(cx) else { bail!("no Cargo.toml, tsconfig.json, go.mod or Python project at the workspace root") };
            let run = super::shell::command(cx, cmd, Default::default()).output();
            let out = match tokio::time::timeout(std::time::Duration::from_secs(600), run).await {
                Ok(r) => r?,
                Err(_) => bail!("`{cmd}` timed out after 600s"),
            };
            let text = String::from_utf8_lossy(&out.stdout);
            let found = located(&text);
            let n = found.len();
            let mut body: String = found.iter().take(MAX_LINES).map(|l| format!("{l}\n")).collect();
            if n > MAX_LINES {
                body.push_str(&format!("... {} more\n", n - MAX_LINES));
            }
            let status = if out.status.success() { "passed" } else { "failed" };
            if body.is_empty() && !out.status.success() {
                body = text.lines().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            }
            Ok(Outcome {
                error: !out.status.success(),
                ..Outcome::ok(format!("`{cmd}` {status}, {n} located diagnostics\n{body}"), format!("diagnostics: {status}, {n} found"))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_only_located_lines() {
        let out = "   Compiling x\nsrc/a.rs:3:5: error: bad\nwarning: summary\nsrc/b.ts(10,2): error TS1\n";
        assert_eq!(super::located(out), ["src/a.rs:3:5: error: bad", "src/b.ts(10,2): error TS1"]);
    }
}
