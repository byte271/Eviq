use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::cancel::Cancel;
use crate::role::{External, Role};

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const RUN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const ARGV_LIMIT: usize = 30_000;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ready,
    SignedOut,
    NoModels,
    Missing,
    Error,
}

#[derive(Serialize)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub status: Status,
    pub models: Vec<String>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

#[derive(Clone, Copy)]
struct Adapter {
    id: &'static str,
    name: &'static str,
    program: &'static str,
}

const ADAPTERS: [Adapter; 5] = [
    Adapter { id: "claude-code", name: "Claude Code", program: "claude" },
    Adapter { id: "codex", name: "Codex", program: "codex" },
    Adapter { id: "grok-build", name: "Grok Build", program: "grok" },
    Adapter { id: "pi", name: "Pi", program: "pi" },
    Adapter { id: "opencode", name: "OpenCode", program: "opencode" },
];

pub const SYSTEM: &str = "# Ensemble\n\
Other coding agents installed on this computer are available as `task` roles marked \"External agent\". Each one works alone in a private copy of the workspace with its own model and tools. Eviq's `review` role then checks its diff, sends the work back once if it finds a concrete problem, and merges the approved files. You remain responsible for the result.\n\
- Delegate to an external agent when a self-contained job plays to its strengths, or when an independent implementation would raise confidence. Do small, quick edits yourself: a delegation costs minutes.\n\
- Split a large request into jobs that own disjoint files and give each to the agent best suited to it. Independent jobs in one response run in parallel. Never give two agents overlapping files.\n\
- An external agent sees only your `prompt`. Write it as a complete brief: the goal, the relevant files and symbols, the constraints and conventions to follow, the exact verification to run, and what done looks like. Never include secrets.\n\
- Treat its report as a claim. After the merge, read the changed files and run the project's checks yourself before you tell the user the work is done. If an agent fails or is unavailable, do the job yourself or give it to another agent.";

const WRAPPER: &str = "You are working for Eviq, a coding agent that delegated this job to you. You are in a private copy of the user's project. When you finish, Eviq reviews your diff and merges the approved files into the user's workspace.\n\n# Job\n{prompt}\n\n# How to work\n- Stay inside this directory. Change only what the job needs, and match the existing style, naming and error handling.\n- Do not commit, push, create branches, install global software, or touch files outside this directory. This copy has no git repository; that is expected.\n- Verify your change with the project's own build or tests when they exist, and fix what you break.\n- Never invent results. If something could not be done or verified, say so plainly.\n\n# Your final message\nEviq reads only your final message. End it with these three parts:\n1. Changed: each file you changed and what changed in it.\n2. Verified: the exact commands you ran and their outcome, or \"Not verified\" and why.\n3. Open: anything unfinished, risky or uncertain.";

fn description(id: &str) -> Option<&'static str> {
    Some(match id {
        "claude-code" => "External agent: Claude Code (Anthropic). Typically strongest at multi-file features, refactors that span a codebase, and careful reasoning about unfamiliar code.",
        "codex" => "External agent: Codex CLI (OpenAI). Typically strongest at precise bug fixes, test-driven changes and terminal-heavy work; its commands run in its own workspace sandbox.",
        "grok-build" => "External agent: Grok Build (xAI). Fast; suited to well-scoped implementation and quick prototypes.",
        "pi" => "External agent: Pi. A minimal agent; suited to small, well-specified edits.",
        "opencode" => "External agent: OpenCode. Uses the providers configured in OpenCode; suited to general implementation.",
        _ => return None,
    })
}

pub fn roles(spec: &str) -> Vec<Role> {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        #[serde(default)]
        model: Option<String>,
    }

    let Ok(entries) = serde_json::from_str::<Vec<Entry>>(spec) else { return Vec::new() };
    entries
        .into_iter()
        .filter_map(|entry| {
            let strength = description(&entry.id)?;
            let model = entry.model.map(|model| model.trim().to_string()).filter(|model| !model.is_empty());
            let description = match &model {
                Some(model) => format!("{strength} Model: {model}."),
                None => format!("{strength} Uses its own default model."),
            };
            Some(Role {
                name: entry.id.clone(),
                description,
                prompt: String::new(),
                external: Some(External { id: entry.id, model }),
                tools: None,
                writes: true,
                scratch: false,
                steps: Vec::new(),
                rounds: 0,
            })
        })
        .collect()
}

pub fn command_for(id: &str, model: Option<&str>, brief: &str, full: bool, out_file: &Path) -> Plan {
    let mut args = Vec::new();
    let mut stdin = None;
    match id {
        "claude-code" => {
            args.extend(["-p".into(), "--output-format".into(), "json".into(), "--permission-mode".into()]);
            args.push(if full { "bypassPermissions" } else { "acceptEdits" }.into());
            if let Some(model) = model.filter(|model| !model.is_empty()) {
                args.extend(["--model".into(), model.into()]);
            }
            stdin = Some(brief.into());
        }
        "codex" => {
            args.extend(["exec".into(), "--skip-git-repo-check".into(), "--sandbox".into(), "workspace-write".into()]);
            if let Some(model) = model.filter(|model| !model.is_empty()) {
                args.extend(["--model".into(), model.into()]);
            }
            args.extend(["--output-last-message".into(), out_file.display().to_string(), "-".into()]);
            stdin = Some(brief.into());
        }
        "grok-build" => {
            args.extend(["--no-auto-update".into(), "-p".into(), argv_brief(brief), "--output-format".into(), "plain".into(), "--cwd".into(), "<root>".into()]);
            if let Some(model) = model.filter(|model| !model.is_empty()) {
                args.extend(["-m".into(), model.into()]);
            }
            if full {
                args.push("--always-approve".into());
            }
        }
        "pi" => {
            args.extend(["-p".into(), "--no-session".into()]);
            if let Some(model) = model.filter(|model| !model.is_empty()) {
                args.extend(["--model".into(), model.into()]);
            }
            if !full {
                args.extend(["--tools".into(), "read,grep,find,ls,edit,write".into()]);
            }
            stdin = Some(brief.into());
        }
        "opencode" => {
            args.extend(["run".into(), "--standalone".into(), "--archived".into()]);
            if full {
                args.push("--auto".into());
            }
            if let Some(model) = model.filter(|model| !model.is_empty()) {
                args.extend(["-m".into(), model.into()]);
            }
            args.push(argv_brief(brief));
        }
        _ => stdin = Some(brief.into()),
    }
    Plan { program: ADAPTERS.iter().find(|adapter| adapter.id == id).map_or_else(|| id.to_string(), |adapter| adapter.program.into()), args, stdin }
}

fn argv_brief(brief: &str) -> String {
    let count = brief.chars().count();
    if count <= ARGV_LIMIT {
        return brief.to_owned();
    }
    let marker = "\n[... middle of prompt truncated ...]\n";
    let keep = ARGV_LIMIT - marker.chars().count();
    let head = keep.div_ceil(2);
    let tail = keep - head;
    let prefix: String = brief.chars().take(head).collect();
    let suffix: String = brief.chars().skip(count - tail).collect();
    format!("{prefix}{marker}{suffix}")
}

fn model_lines(text: &str) -> Vec<String> {
    crate::redact::redact(text)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let lower = line.trim_end_matches(':').to_ascii_lowercase();
            !matches!(lower.as_str(), "model" | "models" | "available models" | "available model ids" | "no models available" | "no models found")
                && !(lower.starts_with("provider ") && lower.contains("model"))
                && !line.chars().all(|ch| matches!(ch, '-' | '=' | '_' | ' '))
        })
        .map(|line| line.trim_start_matches(['-', '*']).trim().to_owned())
        .filter(|line| !line.is_empty())
        .take(300)
        .collect()
}

fn output_text(bytes: &[u8]) -> String {
    crate::redact::redact(&String::from_utf8_lossy(bytes))
}

fn first_line(text: &str, limit: usize) -> String {
    text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim().chars().take(limit).collect()
}

fn stderr_detail(output: &Output, fallback: &str) -> String {
    let line = first_line(&output_text(&output.stderr), 160);
    if line.is_empty() { fallback.into() } else { line }
}

fn clear_eviq_env(command: &mut Command) {
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("EVIQ_")) {
        command.env_remove(name);
    }
}

fn resolve_program(program: &str) -> Option<PathBuf> {
    let windows = cfg!(windows);
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let candidates = if windows {
            vec![dir.join(format!("{program}.exe")), dir.join(format!("{program}.cmd")), dir.join(format!("{program}.bat"))]
        } else {
            vec![dir.join(program)]
        };
        if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
            return Some(path);
        }
    }
    if program == "opencode" && windows {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        let path = local.join("Programs/ai.opencode.desktop/resources/opencode-cli.exe");
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

async fn probe(path: &Path, args: &[&str]) -> Result<Output> {
    let mut command = Command::new(path);
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    clear_eviq_env(&mut command);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    tokio::time::timeout(PROBE_TIMEOUT, command.output()).await.context("probe timed out")?.context("could not run probe")
}

fn found(adapter: Adapter, path: PathBuf, version: String, status: Status, models: Vec<String>, detail: String) -> Found {
    Found {
        id: adapter.id.into(),
        name: adapter.name.into(),
        installed: true,
        path: Some(path.to_string_lossy().into_owned()),
        version: (!version.is_empty()).then_some(version),
        status,
        models,
        detail: detail.chars().take(160).collect(),
    }
}

async fn scan_one(adapter: Adapter) -> Found {
    let Some(path) = resolve_program(adapter.program) else {
        return Found {
            id: adapter.id.into(),
            name: adapter.name.into(),
            installed: false,
            path: None,
            version: None,
            status: Status::Missing,
            models: Vec::new(),
            detail: "Not installed.".into(),
        };
    };
    let version_args = if adapter.id == "grok-build" { &["version"][..] } else { &["--version"][..] };
    let version = match probe(&path, version_args).await {
        Ok(output) if output.status.success() => first_line(&output_text(&output.stdout), 160),
        Ok(output) => {
            let detail = stderr_detail(&output, "Version probe failed.");
            return found(adapter, path, String::new(), Status::Error, Vec::new(), detail);
        }
        Err(error) => return found(adapter, path, String::new(), Status::Error, Vec::new(), crate::redact::redact(&error.to_string())),
    };

    if adapter.id == "claude-code" || adapter.id == "codex" {
        let args = if adapter.id == "claude-code" { &["auth", "status"][..] } else { &["login", "status"][..] };
        return match probe(&path, args).await {
            Ok(output) if output.status.success() => {
                let detail = if adapter.id == "claude-code" { "Uses Claude Code's default model." } else { "Ready." };
                found(adapter, path, version, Status::Ready, Vec::new(), detail.into())
            }
            Ok(output) => {
                let detail = stderr_detail(&output, "Sign in to use this agent.");
                found(adapter, path, version, Status::SignedOut, Vec::new(), detail)
            }
            Err(error) => found(
                adapter,
                path,
                version,
                Status::Error,
                Vec::new(),
                crate::redact::redact(&error.to_string()),
            ),
        };
    }

    let args = match adapter.id {
        "grok-build" => &["models"][..],
        "pi" => &["--list-models"][..],
        "opencode" => &["models"][..],
        _ => &[][..],
    };
    match probe(&path, args).await {
        Ok(output) if output.status.success() => {
            let models = model_lines(&output_text(&output.stdout));
            let status = if models.is_empty() { Status::NoModels } else { Status::Ready };
            let detail = if models.is_empty() { "No models available." } else { "Ready." };
            found(adapter, path, version, status, models, detail.into())
        }
        Ok(output) => {
            let detail = stderr_detail(&output, "Could not list models; check the agent's sign-in.");
            found(adapter, path, version, Status::SignedOut, Vec::new(), detail)
        }
        Err(error) => found(
            adapter,
            path,
            version,
            Status::Error,
            Vec::new(),
            crate::redact::redact(&error.to_string()),
        ),
    }
}

pub async fn scan() -> Vec<Found> {
    let (claude, codex, grok, pi, opencode) = tokio::join!(
        scan_one(ADAPTERS[0]),
        scan_one(ADAPTERS[1]),
        scan_one(ADAPTERS[2]),
        scan_one(ADAPTERS[3]),
        scan_one(ADAPTERS[4]),
    );
    vec![claude, codex, grok, pi, opencode]
}

pub async fn run(ext: &External, root: &Path, brief: &str, full: bool, cancel: Cancel) -> Result<String> {
    let adapter = ADAPTERS.iter().find(|adapter| adapter.id == ext.id).copied().context("unknown external agent")?;
    let program = resolve_program(adapter.program).ok_or_else(|| anyhow::anyhow!("{} is not installed", adapter.name))?;
    let codex_tmp = if ext.id == "codex" { Some(tempfile::Builder::new().prefix("eviq-codex-").tempdir()?) } else { None };
    let codex_out = codex_tmp.as_ref().map(|dir| dir.path().join("last-message.txt"));
    let out_file = codex_out.as_deref().unwrap_or_else(|| Path::new(""));
    let wrapped = WRAPPER.replace("{prompt}", brief);
    let mut plan = command_for(&ext.id, ext.model.as_deref(), &wrapped, full, out_file);
    for arg in &mut plan.args {
        if arg == "<root>" {
            *arg = root.to_string_lossy().into_owned();
        }
    }
    if cfg!(windows) && plan.stdin.is_none() && is_batch_file(&program) {
        bail!("{} can't receive prompts on Windows via its npm shim.", adapter.name);
    }

    let mut command = Command::new(&program);
    command
        .args(&plan.args)
        .current_dir(root)
        .stdin(if plan.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    clear_eviq_env(&mut command);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().with_context(|| format!("could not start {}", adapter.name))?;
    let writer = if let Some(prompt) = plan.stdin.take() {
        let mut stdin = child.stdin.take().context("could not open agent stdin")?;
        Some(tokio::spawn(async move { stdin.write_all(prompt.as_bytes()).await }))
    } else {
        None
    };
    let output = tokio::select! {
        result = tokio::time::timeout(RUN_TIMEOUT, child.wait_with_output()) => {
            match result {
                Ok(result) => result.context("could not read agent output")?,
                Err(_) => bail!("{} timed out after 20 minutes", adapter.name),
            }
        }
        _ = cancel.fired() => bail!("{} was cancelled", adapter.name),
    };
    if let Some(writer) = writer {
        let _ = writer.await;
    }
    if !output.status.success() {
        let stderr = output_text(&output.stderr);
        let tail: String = stderr.chars().rev().take(2_000).collect::<String>().chars().rev().collect();
        let detail: String = if tail.trim().is_empty() { "no error details".into() } else { tail.trim().into() };
        bail!("{} exited with {}: {detail}", adapter.name, output.status);
    }
    let stdout = output_text(&output.stdout);
    let report = match ext.id.as_str() {
        "claude-code" => {
            let response: serde_json::Value = serde_json::from_str(&stdout).context("Claude Code returned invalid JSON")?;
            if response["is_error"] == true {
                bail!("Claude Code reported an error: {}", response["result"].as_str().unwrap_or("no error details"));
            }
            response["result"].as_str().context("Claude Code response has no result field")?.to_owned()
        }
        "codex" => std::fs::read_to_string(codex_out.as_ref().expect("Codex output path"))
            .context("Codex did not write its final message")?,
        _ => stdout,
    };
    Ok(crate::tools::clip(&crate::redact::redact(&report), crate::subagent::TASK_LIMIT))
}

fn is_batch_file(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "cmd" | "bat"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_parse_known_agents_and_ignore_unknown_or_invalid_input() {
        let parsed = roles(
            r#"[{"id":"codex","model":null},{"id":"pi","model":"  vendor/model  "},{"id":"other","model":null}]"#,
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "codex");
        assert!(parsed[0].writes);
        assert!(parsed[0].steps.is_empty());
        assert_eq!(parsed[0].external.as_ref().unwrap().id, "codex");
        assert_eq!(parsed[0].external.as_ref().unwrap().model, None);
        assert!(parsed[0].description.ends_with(" Uses its own default model."));
        assert_eq!(parsed[1].external.as_ref().unwrap().model.as_deref(), Some("vendor/model"));
        assert!(parsed[1].description.ends_with(" Model: vendor/model."));
        assert!(roles("not json").is_empty());
    }

    #[test]
    fn claude_and_codex_plans_use_stdin_and_correct_modes() {
        let claude = command_for("claude-code", None, "brief", false, Path::new("unused"));
        assert_eq!(claude.args, ["-p", "--output-format", "json", "--permission-mode", "acceptEdits"]);
        assert_eq!(claude.stdin.as_deref(), Some("brief"));
        let claude_full = command_for("claude-code", Some("opus"), "brief", true, Path::new("unused"));
        assert!(claude_full.args.ends_with(&["--model".into(), "opus".into()]));
        assert!(claude_full.args.contains(&"bypassPermissions".into()));

        let codex = command_for("codex", None, "brief", false, Path::new("out.md"));
        assert_eq!(
            codex.args,
            ["exec", "--skip-git-repo-check", "--sandbox", "workspace-write", "--output-last-message", "out.md", "-"]
        );
        assert_eq!(codex.stdin.as_deref(), Some("brief"));
        let codex_model = command_for("codex", Some("o4"), "brief", true, Path::new("out.md"));
        assert!(codex_model.args.contains(&"o4".into()));
        assert!(codex_model.args.contains(&"workspace-write".into()));
    }

    #[test]
    fn grok_and_pi_plans_cover_model_approval_tools_and_stdin() {
        let grok = command_for("grok-build", None, "brief", false, Path::new("unused"));
        assert_eq!(
            grok.args,
            ["--no-auto-update", "-p", "brief", "--output-format", "plain", "--cwd", "<root>"]
        );
        assert!(grok.stdin.is_none());
        let grok_full = command_for("grok-build", Some("grok-3"), "brief", true, Path::new("unused"));
        assert!(grok_full.args.ends_with(&["-m".into(), "grok-3".into(), "--always-approve".into()]));

        let pi = command_for("pi", None, "brief", false, Path::new("unused"));
        assert_eq!(pi.args, ["-p", "--no-session", "--tools", "read,grep,find,ls,edit,write"]);
        assert_eq!(pi.stdin.as_deref(), Some("brief"));
        let pi_full = command_for("pi", Some("model"), "brief", true, Path::new("unused"));
        assert_eq!(pi_full.args, ["-p", "--no-session", "--model", "model"]);
    }

    #[test]
    fn opencode_plans_run_standalone_and_enable_auto_only_in_full_mode() {
        let opencode = command_for("opencode", None, "brief", false, Path::new("unused"));
        assert_eq!(opencode.args, ["run", "--standalone", "--archived", "brief"]);
        assert!(opencode.stdin.is_none());
        let full = command_for("opencode", Some("provider/model"), "brief", true, Path::new("unused"));
        assert_eq!(full.args, ["run", "--standalone", "--archived", "--auto", "-m", "provider/model", "brief"]);
    }

    #[test]
    fn argv_prompts_are_middle_truncated_to_thirty_thousand_characters() {
        let prompt = format!("{}x{}", "a".repeat(20_000), "b".repeat(20_000));
        for plan in [
            command_for("grok-build", None, &prompt, false, Path::new("unused")),
            command_for("opencode", None, &prompt, false, Path::new("unused")),
        ] {
            let arg = plan.args.iter().find(|arg| arg.contains("truncated")).unwrap();
            assert_eq!(arg.chars().count(), ARGV_LIMIT);
            assert!(arg.starts_with(&"a".repeat(100)));
            assert!(arg.ends_with(&"b".repeat(100)));
        }
    }

    #[test]
    fn model_lines_trim_headers_blanks_and_cap_at_three_hundred() {
        let rows = format!("Available models:\n\n{}", (0..305).map(|n| format!(" model-{n} ")).collect::<Vec<_>>().join("\n"));
        let parsed = model_lines(&rows);
        assert_eq!(parsed.len(), 300);
        assert_eq!(parsed[0], "model-0");
        assert_eq!(parsed[299], "model-299");
    }
}
