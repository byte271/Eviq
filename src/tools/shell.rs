//! Shell tool: runs `bash -c` in the workspace, in its own process group so it can be killed whole.

use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::future::BoxFuture;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{Ctx, Effect, Outcome, Tool, args, clip, spec, str_arg};
use crate::message::ToolSpec;

const OUTPUT_CHARS: usize = 30_000;

pub struct Shell;

#[derive(Deserialize)]
struct ShellArgs {
    command: String,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    network: bool,
}

impl Tool for Shell {
    fn spec(&self) -> ToolSpec {
        spec(
            "shell",
            "Run a bash command in the workspace root and return combined stdout/stderr with the exit \
             code. Each call starts a fresh shell (use `cd dir && ...`). Default timeout 120s, max \
             1800s. There is no stdin: pass flags like `--yes`, and never start an interactive program \
             or an editor. Use it to build, test, run git and inspect the system. Prefer `read`, \
             `grep` and `find` for files. Every change a command makes is captured by checkpoints. \
             Set `background: true` for servers, watchers and anything long-running: it returns after \
             `timeout` seconds (default 3) with the output so far and a job id for `jobs`. Commands are \
             sandboxed: they can write only the workspace, temp and package-cache directories, and have \
             no network unless you set `network: true` (for installs and downloads).",
            json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer", "minimum": 1, "maximum": 1800, "description": "Seconds"},
                    "background": {"type": "boolean"},
                    "network": {"type": "boolean"}
                },
                "required": ["command"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        let net = if input["network"].as_bool() == Some(true) { "  [network]" } else { "" };
        format!("$ {}{net}", str_arg(input, "command"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: ShellArgs = args(input)?;
            let limit = Duration::from_secs(a.timeout.unwrap_or(120).clamp(1, 1800));
            let started = Instant::now();
            if a.background {
                let id = cx.jobs.start(cx, &a.command, a.network)?;
                cx.jobs.wait(id, Duration::from_secs(a.timeout.unwrap_or(3).min(60)), cx).await;
                let (text, state) = cx.jobs.read(id, false)?;
                return Ok(Outcome::ok(
                    format!("{text}\n[job {id}: {state}; read more with `jobs`]"),
                    format!("$ {} → job {id} {state}", short(&a.command)),
                ));
            }
            let mut child = command(cx, &a.command, a.network).spawn()?;
            let pgid = child.id().map(|p| p as i32);
            let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
            let readers = [
                tokio::spawn(pump(child.stdout.take().unwrap(), buf.clone())),
                tokio::spawn(pump(child.stderr.take().unwrap(), buf.clone())),
            ];

            let status = tokio::select! {
                s = child.wait() => Ok(s?),
                _ = tokio::time::sleep(limit) => Err(format!("timed out after {}s", limit.as_secs())),
                _ = cx.cancel.fired() => Err("cancelled".to_string()),
            };
            if let Some(pgid) = pgid {
                // Reap the whole group: background children would otherwise outlive the call.
                unsafe { libc::kill(-pgid, libc::SIGKILL) };
            }
            let _ = child.wait().await;
            for r in readers {
                // Grandchildren may hold the pipes open; do not wait for them forever.
                let _ = tokio::time::timeout(Duration::from_millis(300), r).await;
            }

            let raw = String::from_utf8_lossy(&buf.lock().unwrap()).into_owned();
            let text = clip(&clean(&raw), OUTPUT_CHARS);
            let secs = started.elapsed().as_secs_f64();
            let lines = text.lines().count();
            let short = short(&a.command);
            Ok(match status {
                Ok(s) => {
                    let code = s.code().map_or_else(|| "signal".to_string(), |c| c.to_string());
                    let body = if text.trim().is_empty() { "(no output)".to_string() } else { text };
                    Outcome {
                        content: format!("{body}\n[exit {code}, {secs:.1}s]"),
                        summary: format!("$ {short} → exit {code} ({lines} lines, {secs:.1}s)"),
                        error: !s.success(),
                        diff: None,
                        image: None,
                    }
                }
                Err(why) => Outcome {
                    content: format!("{text}\n[{why}; the process group was killed]"),
                    summary: format!("$ {short} → {why}"),
                    error: true,
                    diff: None,
                    image: None,
                },
            })
        })
    }
}

pub(super) fn command(cx: &Ctx, cmd: &str, network: bool) -> tokio::process::Command {
    let mut c = crate::sandbox::command(&cx.root, cmd, network);
    c.current_dir(&cx.root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("EVIQ", "1")
        .process_group(0)
        .kill_on_drop(true);
    c
}

fn short(cmd: &str) -> String {
    cmd.lines().next().unwrap_or("").chars().take(80).collect()
}

async fn pump(mut r: impl AsyncRead + Unpin, buf: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let mut b = buf.lock().unwrap();
        if b.len() < 8 << 20 {
            b.extend_from_slice(&chunk[..n]);
        }
    }
}

/// Strips terminal escapes and collapses carriage-return progress bars to their final state.
pub(super) fn clean(raw: &str) -> String {
    static ANSI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-B]").unwrap());
    let stripped = ANSI.replace_all(raw, "");
    stripped.split('\n').map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

/// True when every part of `cmd` is a command known to only read. Deliberately conservative:
/// anything it does not understand counts as a possible write.
pub fn is_read_only(cmd: &str) -> bool {
    let cmd = cmd.replace("2>&1", "").replace("2>/dev/null", "").replace(">/dev/null", "");
    if ["`", "$(", "<(", ">(", ">", "\n"].iter().any(|t| cmd.contains(t)) {
        return false;
    }
    let normalized = cmd.replace("&&", ";").replace("||", ";").replace('|', ";");
    if normalized.contains('&') {
        return false;
    }
    normalized.split(';').map(str::trim).filter(|s| !s.is_empty()).all(segment_reads)
}

fn segment_reads(seg: &str) -> bool {
    let words: Vec<&str> = seg.split_whitespace().collect();
    let Some(first) = words.first() else { return true };
    let rest = &words[1..];
    match *first {
        "ls" | "cat" | "head" | "tail" | "wc" | "pwd" | "echo" | "grep" | "rg" | "file" | "stat" | "du" | "df" | "which" | "tree"
        | "sort" | "uniq" | "cut" | "diff" | "date" | "uname" | "true" | "basename" | "dirname" | "realpath" | "nl" | "tr" | "column"
        | "jq" => true,
        "find" => !rest.iter().any(|w| w.starts_with("-exec") || w.starts_with("-ok") || *w == "-delete" || w.starts_with("-fprint")),
        "cd" => true,
        "git" => match rest.first().copied() {
            Some("status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "blame" | "describe" | "shortlog") => true,
            Some("branch") => rest[1..].iter().all(|w| matches!(*w, "-a" | "-v" | "-vv" | "-r" | "--list" | "--show-current")),
            Some("remote") => rest[1..].iter().all(|w| *w == "-v"),
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_ctx;

    #[test]
    fn read_only_classification() {
        for ok in ["ls -la", "git status && git diff --stat", "grep -rn foo src | head -20", "cd src && cat a.rs", "find . -name '*.rs'"] {
            assert!(is_read_only(ok), "{ok}");
        }
        for bad in [
            "rm -rf x",
            "echo hi > f",
            "find . -delete",
            "git push",
            "cat $(which x)",
            "ls & rm x",
            "sed -i s/a/b/ f",
            "git branch -D x",
            "env",
        ] {
            assert!(!is_read_only(bad), "{bad}");
        }
    }

    #[test]
    fn cleans_escapes_and_progress() {
        assert_eq!(clean("\x1b[31mred\x1b[0m\n10%\r50%\r100%\n"), "red\n100%\n");
    }

    #[tokio::test]
    async fn runs_times_out_and_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let o = Shell.run(json!({"command": "echo out; echo err >&2; exit 3"}), &cx).await.unwrap();
        assert!(o.error && o.content.contains("out") && o.content.contains("err") && o.content.contains("[exit 3"));
        let t = Instant::now();
        let o = Shell.run(json!({"command": "sleep 30 & sleep 30", "timeout": 1}), &cx).await.unwrap();
        assert!(o.content.contains("timed out") && t.elapsed() < Duration::from_secs(5), "{}", o.content);
        let cancel = cx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel.fire();
        });
        let o = Shell.run(json!({"command": "sleep 30"}), &cx).await.unwrap();
        assert!(o.content.contains("cancelled"));
    }
}
