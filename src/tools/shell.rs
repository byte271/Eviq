//! Shell tool: runs `bash -c` in the workspace, in its own process group so it can be killed whole.

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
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
use crate::sandbox::Grant;

const OUTPUT_CHARS: usize = 30_000;
const WATCH_KEEP: usize = 1 << 20;

/// Bounded rolling output used only for early-stop matching. The final tool result remains capped
/// separately, so matches after that cap still reach the watcher. Boundary-sensitive regex matches
/// count while streaming only when following bytes make their boundary stable; otherwise they wait
/// until more output arrives or the streams close.
#[derive(Default)]
pub(crate) struct StreamWatch {
    data: Vec<u8>,
    context: bool,
    writes: usize,
}

impl StreamWatch {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        self.writes += 1;
        let logical_len = self.data.len() - usize::from(self.context);
        if logical_len > 2 * WATCH_KEEP {
            let cut = logical_len - WATCH_KEEP;
            // Keep the byte immediately before the retained logical window as context. It is not
            // part of the match start positions, but word/line boundaries can inspect it.
            let context_index = usize::from(self.context) + cut - 1;
            self.data.drain(..context_index);
            self.context = true;
        }
    }

    pub(crate) fn writes(&self) -> usize {
        self.writes
    }

    pub(crate) fn contains(&self, regex: &Regex, pattern: &str, closed: bool) -> bool {
        let text = String::from_utf8_lossy(&self.data);
        stable_regex_match(regex, &text, usize::from(self.context), closed, boundary_sensitive(pattern))
    }
}

/// Matches streaming text without treating the current end of available output as stable. While
/// the stream is open, a boundary-sensitive match counts only when at least one following byte has
/// already arrived; end-of-input anchors and trailing word boundaries therefore cannot be revoked
/// by future output. `shortest_match_at` also exposes non-greedy earlier matches that `find` can
/// hide when a greedy prefix extends into the unfinished tail. `start` skips a retained context
/// byte after truncation while still letting boundaries inspect it.
pub(crate) fn stable_regex_match(regex: &Regex, text: &str, start: usize, closed: bool, boundary_sensitive: bool) -> bool {
    if !boundary_sensitive {
        return regex.is_match(text);
    }
    let Some(end) = regex.shortest_match_at(text, start) else { return false };
    closed || end < text.len()
}

pub(crate) fn boundary_sensitive(pattern: &str) -> bool {
    pattern.contains('^')
        || pattern.contains('$')
        || pattern.contains("\\b")
        || pattern.contains("\\B")
        || pattern.contains("\\A")
        || pattern.contains("\\z")
        || pattern.contains("\\Z")
}

pub struct Shell;

fn compile_stop(pattern: Option<&str>) -> Result<Option<(Regex, String)>> {
    let Some(pattern) = pattern.filter(|pattern| !pattern.trim().is_empty()) else { return Ok(None) };
    anyhow::ensure!(pattern.len() <= 4096, "stop_on regex is too long");
    Ok(Some((Regex::new(pattern)?, pattern.to_string())))
}

fn spawn_buffer_watch(
    watch: Arc<Mutex<StreamWatch>>,
    pgid: Option<i32>,
    rule: (Regex, String),
    stopped: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut scanned_write = 0;
        loop {
            let matched = {
                let output = watch.lock().unwrap();
                if output.writes() == scanned_write {
                    false
                } else {
                    scanned_write = output.writes();
                    output.contains(&rule.0, &rule.1, false)
                }
            };
            if matched {
                stopped.store(true, Ordering::SeqCst);
                if let Some(pgid) = pgid {
                    unsafe { libc::kill(-pgid, libc::SIGKILL) };
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
}

#[derive(Deserialize)]
struct ShellArgs {
    command: String,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    git_write: bool,
    #[serde(default)]
    stop_on: Option<String>,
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
             `timeout` seconds (default 3) with the output so far and a job id for `jobs`. Output is \
             streamed while the process runs. Set `stop_on` to a precise regular expression for output \
             that proves the run cannot succeed (for example a compiler's exact error marker): the whole \
             process group is killed as soon as it appears, instead of waiting for the timeout. Anchors \
             and word boundaries wait for enough following output to make the boundary stable, so a \
             partial flush cannot trigger them. Do not use broad words like `error` when a passing run \
             may print them. For servers, use \
             `background: true` and `jobs` with an output `pattern` rather than fixed sleeps. Commands are \
             sandboxed: they can write only the workspace, temp and package-cache directories, `.git` is \
             read-only unless you set `git_write: true` (commit, checkout, ...), and there is no network \
             unless you set `network: true` (installs, downloads). Both flags ask the user.",
            json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer", "minimum": 1, "maximum": 1800, "description": "Seconds"},
                    "background": {"type": "boolean"},
                    "network": {"type": "boolean"},
                    "git_write": {"type": "boolean"},
                    "stop_on": {"type": "string", "description": "Regex that kills the process group as soon as streamed output matches"}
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
        let git = if input["git_write"].as_bool() == Some(true) { "  [git write]" } else { "" };
        format!("$ {}{net}{git}", str_arg(input, "command"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: ShellArgs = args(input)?;
            let stop = compile_stop(a.stop_on.as_deref())?;
            let limit = Duration::from_secs(a.timeout.unwrap_or(120).clamp(1, 1800));
            let started = Instant::now();
            if a.background {
                let id = cx.jobs.start(cx, &a.command, Grant { network: a.network, git_write: a.git_write }, stop)?;
                cx.jobs.wait(id, Duration::from_secs(a.timeout.unwrap_or(3).min(60)), cx).await;
                let (text, state) = cx.jobs.read(id, false)?;
                return Ok(Outcome::ok(
                    format!("{text}\n[job {id}: {state}; read more with `jobs`]"),
                    format!("$ {} → job {id} {state}", short(&a.command)),
                ));
            }
            let _write_lock = if super::is_read_only(&a.command) { None } else { cx.lock_live_workspace_write()? };
            let mut child = command(cx, &a.command, Grant { network: a.network, git_write: a.git_write }).spawn()?;
            let _tracked = crate::reaper::Tracked::new(child.id());
            let pgid = child.id().map(|p| p as i32);
            let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
            let watch = stop.is_some().then(|| Arc::new(Mutex::new(StreamWatch::default())));
            let stopped = Arc::new(AtomicBool::new(false));
            let stop_pattern = stop.as_ref().map(|(_, pattern)| pattern.clone());
            let monitor = stop.map(|rule| spawn_buffer_watch(watch.clone().expect("stop watcher"), pgid, rule, stopped.clone()));
            let readers = [
                tokio::spawn(pump(child.stdout.take().unwrap(), buf.clone(), watch.clone())),
                tokio::spawn(pump(child.stderr.take().unwrap(), buf.clone(), watch.clone())),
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
            if let Some(monitor) = monitor {
                monitor.abort();
            }

            let status = if stopped.load(Ordering::SeqCst) {
                Err(format!("stopped early: output matched `{}`", stop_pattern.as_deref().unwrap_or("stop_on")))
            } else {
                status
            };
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
                        summary: format!("$ {short} → exit {code} ({lines} line{}, {secs:.1}s)", if lines == 1 { "" } else { "s" }),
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

pub(super) fn command(cx: &Ctx, cmd: &str, grant: Grant) -> tokio::process::Command {
    let mut c = crate::sandbox::command_with_writable(&cx.root, cx.home.as_deref(), cmd, grant);
    c.current_dir(&cx.root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("EVIQ", "1")
        // Worker-result capture is process-to-runner control state, not input for commands the
        // worker happens to run. Keeping it out of shells prevents a nested accidental `eviq` call
        // from overwriting the exact evidence for the real worker invocation.
        .env_remove("EVIQ_WORKER_RESULT")
        .process_group(0)
        .kill_on_drop(true);
    if let Some(home) = &cx.home {
        if let Some(real) = dirs::home_dir() {
            // Rustup shims resolve toolchains relative to the real user installation. Keep those
            // toolchain roots while replacing HOME so agent files and credentials stay isolated.
            for (var, rel) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
                let path = real.join(rel);
                if path.is_dir() && std::env::var_os(var).is_none() {
                    c.env(var, path);
                }
            }
        }
        c.env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_DATA_HOME", home.join(".local/share"));
    }
    c
}

fn short(cmd: &str) -> String {
    cmd.lines().next().unwrap_or("").chars().take(80).collect()
}

async fn pump(mut r: impl AsyncRead + Unpin, buf: Arc<Mutex<Vec<u8>>>, watch: Option<Arc<Mutex<StreamWatch>>>) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if let Some(watch) = &watch {
            watch.lock().unwrap().push(&chunk[..n]);
        }
        let mut b = buf.lock().unwrap();
        if b.len() < 8 << 20 {
            b.extend_from_slice(&chunk[..n]);
        }
    }
}

/// Strips terminal escapes and collapses carriage-return progress bars to their final state.
pub(crate) fn clean(raw: &str) -> String {
    static ANSI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-B]").unwrap());
    let stripped = ANSI.replace_all(raw, "");
    stripped.split('\n').map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_ctx;

    #[test]
    fn cleans_escapes_and_progress() {
        assert_eq!(clean("\x1b[31mred\x1b[0m\n10%\r50%\r100%\n"), "red\n100%\n");
    }

    #[test]
    fn stream_end_anchor_does_not_use_the_latest_newline_as_eof() {
        let regex = Regex::new("fatal\\n\\z").unwrap();
        assert!(!stable_regex_match(&regex, "fatal\ncontinuing", 0, false, true));
        assert!(!stable_regex_match(&regex, "fatal\ncontinuing", 0, true, true));
        assert!(!stable_regex_match(&regex, "fatal\n", 0, false, true));
        assert!(stable_regex_match(&regex, "fatal\n", 0, true, true));

        let line = Regex::new("(?m)^fatal$").unwrap();
        assert!(stable_regex_match(&line, "fatal\ncontinuing", 0, false, true));
    }

    #[test]
    fn greedy_stream_match_still_sees_a_completed_line() {
        let regex = Regex::new("(?m)^READY\\s*$").unwrap();
        assert_eq!(regex.find("READY\n  ").map(|m| m.end()), Some(8));
        assert!(stable_regex_match(&regex, "READY\n  ", 0, false, true));
    }

    #[test]
    fn truncated_stream_watch_uses_context_without_hiding_later_matches() {
        let watch = StreamWatch { data: b"xREADY rest".to_vec(), context: true, writes: 1 };
        let broad = Regex::new("(?s).*READY\\b").unwrap();
        assert!(watch.contains(&broad, "(?s).*READY\\b", false));

        let bounded = Regex::new("\\bREADY\\b").unwrap();
        assert!(!watch.contains(&bounded, "\\bREADY\\b", false));
    }

    #[tokio::test]
    async fn stream_end_anchor_does_not_stop_before_real_eof() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let o = Shell
            .run(json!({"command": "echo fatal; printf continuing; sleep 0.2; echo done", "timeout": 2, "stop_on": "fatal\\n\\z"}), &cx)
            .await
            .unwrap();
        assert!(!o.error, "{}", o.content);
        assert!(o.content.contains("done"), "{}", o.content);
        assert!(!o.content.contains("stopped early"), "{}", o.content);
    }

    #[tokio::test]
    async fn stop_on_kills_as_soon_as_output_matches() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let started = Instant::now();
        let o = Shell.run(json!({"command": "echo fatal-marker; sleep 30", "timeout": 10, "stop_on": "fatal-marker"}), &cx).await.unwrap();
        assert!(o.error, "{}", o.content);
        assert!(o.content.contains("stopped early"), "{}", o.content);
        assert!(started.elapsed() < Duration::from_secs(3), "{}", o.content);
    }

    #[tokio::test]
    async fn stop_on_sees_output_after_the_result_cap() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let started = Instant::now();
        let command = "python3 -c 'import sys,time; sys.stdout.write(\"x\"*9000000+\"\\n\"); print(\"fatal-late-marker\"); sys.stdout.flush(); time.sleep(30)'";
        let o = Shell.run(json!({"command": command, "timeout": 10, "stop_on": "fatal-late-marker"}), &cx).await.unwrap();
        assert!(o.error && o.content.contains("stopped early"), "{}", o.content);
        assert!(started.elapsed() < Duration::from_secs(3), "{}", o.content);
    }

    #[tokio::test]
    async fn anchored_stop_on_waits_for_the_line_to_finish() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let o = Shell
            .run(json!({"command": "printf fatal; sleep 0.2; echo x; sleep 30", "timeout": 1, "stop_on": "(?m)^fatal$"}), &cx)
            .await
            .unwrap();
        assert!(o.content.contains("timed out"), "{}", o.content);
        assert!(!o.content.contains("stopped early"), "{}", o.content);

        let started = Instant::now();
        let o = Shell.run(json!({"command": "echo fatal; sleep 30", "timeout": 10, "stop_on": "(?m)^fatal$"}), &cx).await.unwrap();
        assert!(o.content.contains("stopped early"), "{}", o.content);
        assert!(started.elapsed() < Duration::from_secs(3), "{}", o.content);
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
