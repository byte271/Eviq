//! Shell tool: runs `bash -c` in the workspace, in its own process group so it can be killed whole.

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::future::{BoxFuture, join_all};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{Ctx, Effect, Outcome, Tool, args, clip, spec, str_arg};
use crate::message::ToolSpec;
use crate::sandbox::Grant;

const OUTPUT_CHARS: usize = 30_000;
const WATCH_KEEP: usize = 1 << 20;
const FAILURE_QUIET: Duration = Duration::from_secs(20);
const FAILURE_STOP_MESSAGE: &str = "[Eviq stopped this command: its output already reports failure and it printed nothing for 20s. Re-run with a longer quiet period only if more output was expected.]";
pub(crate) const STREAM_CONTEXT_LEN: usize = 4;

/// Bounded rolling output used only for early-stop matching. The final tool result remains capped
/// separately, so matches after that cap still reach the watcher. Boundary-sensitive regex matches
/// count while streaming only when following bytes make their boundary stable; otherwise they wait
/// until more output arrives or the streams close.
#[derive(Default)]
pub(crate) struct StreamWatch {
    data: Vec<u8>,
    context_len: usize,
    writes: usize,
}

/// Trims rolling output to `keep` logical bytes while retaining up to four exact bytes before the
/// logical window. Four bytes cover a full UTF-8 scalar split by the window edge, so word/line
/// boundaries at the first logical byte still see their real left context instead of a fabricated
/// stream start or a partial replacement character. Returns how many logical bytes were dropped.
pub(crate) fn trim_rolling(data: &mut Vec<u8>, context_len: &mut usize, keep: usize) -> usize {
    let logical_len = data.len() - *context_len;
    if logical_len <= 2 * keep {
        return 0;
    }
    let cut = logical_len - keep;
    let mut new_logical_pos = *context_len + cut;
    // Do not make the logical window start inside a UTF-8 scalar. Moving the edge back to the
    // scalar's lead byte keeps lossless context for the lossy text view used by Unicode regexes.
    for _ in 0..STREAM_CONTEXT_LEN - 1 {
        if data.get(new_logical_pos).is_some_and(|byte| byte & 0b1100_0000 == 0b1000_0000) && new_logical_pos > 0 {
            new_logical_pos -= 1;
        } else {
            break;
        }
    }
    let cut = new_logical_pos - *context_len;
    let new_context_len = STREAM_CONTEXT_LEN.min(new_logical_pos);
    let drain = new_logical_pos - new_context_len;
    data.drain(..drain);
    *context_len = new_context_len;
    cut
}

impl StreamWatch {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        self.writes += 1;
        trim_rolling(&mut self.data, &mut self.context_len, WATCH_KEEP);
    }

    pub(crate) fn writes(&self) -> usize {
        self.writes
    }

    pub(crate) fn contains(&self, regex: &Regex, pattern: &str, closed: bool) -> bool {
        stable_regex_match(regex, &self.data, self.context_len, closed, right_sensitive(pattern))
    }
}

fn incomplete_utf8_suffix_start(data: &[u8]) -> Option<usize> {
    let mut continuation = 0;
    for (index, &byte) in data.iter().enumerate().rev().take(4) {
        if byte & 0b1100_0000 == 0b1000_0000 {
            continuation += 1;
            continue;
        }
        let needed = match byte {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        return (needed > continuation + 1).then_some(index);
    }
    None
}

/// Whether a match ending exactly at the current end survives every possible kind of following
/// byte. Rust regex look-around is limited to line/end anchors and word boundaries, so ASCII word,
/// non-word and newline bytes cover the distinctions that can invalidate such a match. Requiring
/// the extended match to end no later than the original end also prevents the probe byte itself
/// or the probe's artificial end-of-input from manufacturing evidence.
fn stable_at_current_end(regex: &Regex, data: &[u8], start: usize, end: usize) -> bool {
    let mut probed = data.to_vec();
    for &sentinel in b"a \n" {
        probed.push(sentinel);
        let text = String::from_utf8_lossy(&probed);
        let stable = regex.shortest_match_at(&text, start).is_some_and(|probed_end| probed_end <= end);
        probed.pop();
        if !stable {
            return false;
        }
    }
    true
}

fn lossy_len(data: &[u8]) -> usize {
    String::from_utf8_lossy(data).len()
}

/// Matches streaming bytes as UTF-8 text without treating the current end of available output as
/// stable. Invalid bytes decode as replacement characters so Unicode wildcards can cross permanent
/// non-UTF-8 diagnostics; trailing incomplete scalars are not trusted for right-boundary evidence
/// until their remaining bytes arrive. Right-boundary matches count once a following byte makes
/// them stable, or when the same evidence survives every possible following byte category.
/// `shortest_match_at` exposes non-greedy earlier matches that `find` can hide in an unfinished tail.
pub(crate) fn stable_regex_match(regex: &Regex, data: &[u8], start: usize, closed: bool, right_sensitive: bool) -> bool {
    let text = String::from_utf8_lossy(data);
    let start = lossy_len(&data[..start]);
    if !right_sensitive {
        return regex.is_match_at(&text, start);
    }
    let Some(end) = regex.shortest_match_at(&text, start) else { return false };
    if closed {
        return true;
    }
    if let Some(incomplete) = incomplete_utf8_suffix_start(data)
        && end >= lossy_len(&data[..incomplete])
    {
        return false;
    }
    if end < text.len() {
        return true;
    }
    stable_at_current_end(regex, data, start, end)
}

pub(crate) fn right_sensitive(pattern: &str) -> bool {
    pattern.contains('$') || pattern.contains("\\b") || pattern.contains("\\B") || pattern.contains("\\z") || pattern.contains("\\Z")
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
    batch_stopped: Option<Arc<AtomicBool>>,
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
                if let Some(batch_stopped) = &batch_stopped {
                    batch_stopped.store(true, Ordering::SeqCst);
                }
                if let Some(pgid) = pgid {
                    crate::reaper::kill(pgid);
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
}

#[derive(Deserialize)]
struct ShellArgs {
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    commands: Option<Vec<String>>,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    git_write: bool,
    #[serde(default)]
    stop_on: Option<String>,
}

struct RunLimits {
    output_chars: usize,
    failure_quiet: Duration,
}

async fn wait_for_batch_stop(stopped: Option<Arc<AtomicBool>>) {
    let Some(stopped) = stopped else { return std::future::pending::<()>().await };
    while !stopped.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn run_one(
    cx: &Ctx,
    cmd: &str,
    grant: Grant,
    limit: Duration,
    stop: Option<(Regex, String)>,
    batch_stopped: Option<Arc<AtomicBool>>,
    limits: RunLimits,
) -> Result<Outcome> {
    let started = Instant::now();
    let mut child = crate::reaper::spawn_async(&mut command(cx, cmd, grant)?)?;
    let _tracked = crate::reaper::Tracked::new(child.id());
    let pgid = child.id().map(|p| p as i32);
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let watch = stop.is_some().then(|| Arc::new(Mutex::new(StreamWatch::default())));
    let failure_watch = Arc::new(Mutex::new(FailureWatch::default()));
    let last_output = Arc::new(Mutex::new(Instant::now()));
    let stopped = Arc::new(AtomicBool::new(false));
    let stop_pattern = stop.as_ref().map(|(_, pattern)| pattern.clone());
    let stop_rule = stop.clone();
    let monitor =
        stop.map(|rule| spawn_buffer_watch(watch.clone().expect("stop watcher"), pgid, rule, stopped.clone(), batch_stopped.clone()));
    let readers = [
        tokio::spawn(pump(child.stdout.take().unwrap(), buf.clone(), watch.clone(), failure_watch.clone(), last_output.clone())),
        tokio::spawn(pump(child.stderr.take().unwrap(), buf.clone(), watch.clone(), failure_watch.clone(), last_output.clone())),
    ];

    let status = tokio::select! {
        s = child.wait() => Ok(s?),
        _ = tokio::time::sleep(limit) => Err(format!("timed out after {}s", limit.as_secs())),
        _ = cx.cancel.fired() => Err("cancelled".to_string()),
        _ = wait_for_batch_stop(batch_stopped.clone()) => Err("stopped early: parallel output matched stop_on".to_string()),
        _ = wait_for_failure_quiet(failure_watch, last_output, limits.failure_quiet) => Err(FAILURE_STOP_MESSAGE.to_string()),
    };
    if let Some(pgid) = pgid {
        // Reap the whole group: background children would otherwise outlive the call.
        crate::reaper::kill(pgid);
    }
    let _ = child.wait().await;
    for r in readers {
        // Grandchildren may hold the pipes open; do not wait for them forever.
        let _ = tokio::time::timeout(Duration::from_millis(300), r).await;
    }
    if let Some((regex, pattern)) = stop_rule
        && let Some(watch) = &watch
        && watch.lock().unwrap().contains(&regex, &pattern, true)
    {
        stopped.store(true, Ordering::SeqCst);
        if let Some(batch_stopped) = &batch_stopped {
            batch_stopped.store(true, Ordering::SeqCst);
        }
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
    let text = clip(&clean(&raw), limits.output_chars);
    let secs = started.elapsed().as_secs_f64();
    let lines = text.lines().count();
    let short = short(cmd);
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
                pictures: Vec::new(),
            }
        }
        Err(why) => {
            let content = if why == FAILURE_STOP_MESSAGE {
                format!("{text}\n{why}")
            } else {
                format!("{text}\n[{why}; the process group was killed]")
            };
            Outcome { content, summary: format!("$ {short} → {why}"), error: true, diff: None, image: None, pictures: Vec::new() }
        }
    })
}

#[derive(Default)]
struct FailureWatch {
    line: Vec<u8>,
    scanned: usize,
    failed: bool,
}

impl FailureWatch {
    fn push(&mut self, bytes: &[u8]) {
        if self.failed {
            return;
        }
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            let complete = part.ends_with(b"\n");
            let candidate = String::from_utf8_lossy(&self.line[self.scanned.saturating_sub(8)..]).to_ascii_lowercase();
            let has_failure_marker = ["fail", "exit", "tests:"].iter().any(|marker| candidate.contains(marker));
            if self.scanned == 0 || self.line.len() <= 4_096 || complete || has_failure_marker {
                let line = String::from_utf8_lossy(&self.line);
                if crate::brief::output_shows_failure(&line) {
                    self.failed = true;
                    return;
                }
            }
            self.scanned = self.line.len();
            if complete {
                self.line.clear();
                self.scanned = 0;
            } else if self.line.len() > WATCH_KEEP {
                let drain = self.line.len() - WATCH_KEEP;
                self.line.drain(..drain);
                self.scanned = self.scanned.saturating_sub(drain);
            }
        }
    }
}

async fn wait_for_failure_quiet(failure: Arc<Mutex<FailureWatch>>, last_output: Arc<Mutex<Instant>>, quiet: Duration) {
    loop {
        if failure.lock().unwrap().failed && last_output.lock().unwrap().elapsed() >= quiet {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
             streamed while the process runs. A background job ends with your turn unless it is still listening on a port or you set \
             `keep: true`. Set it only for something the user is meant to keep using after you finish, \
             such as the dev server or preview they asked you to start; leave it off for servers you \
             start only to test against. The user sees each kept job with its port and can stop it. Set `stop_on` to a precise regular expression for output \
             that proves the run cannot succeed (for example a compiler's exact error marker): the whole \
             process group is killed as soon as it appears, instead of waiting for the timeout. Anchors \
             and word boundaries wait for enough following output to make the boundary stable, so a \
             partial flush cannot trigger them. Do not use broad words like `error` when a passing run \
             may print them. For servers, use \
             `background: true` and `jobs` with an output `pattern` rather than fixed sleeps. Use `commands` \
             with up to 8 independent shell commands when reads or checks can run at the same time; they \
             execute concurrently and share this call's timeout and stop condition; a stop match in one \
             command stops the whole batch. Do not batch commands \
             that write the same files or depend on each other's output. Commands are \
             sandboxed: they can write only the workspace, temp and package-cache directories, `.git` is \
             read-only unless you set `git_write: true` (commit, checkout, ...), and there is no network \
             unless you set `network: true` (installs, downloads). Both flags ask the user. \
             `git commit` must pass `-m` (there is no editor). Eviq removes API keys, session ids, \
             and machine paths from that message before git runs.",
            json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "commands": {"type": "array", "items": {"type": "string"}, "maxItems": 8, "description": "Independent commands to run concurrently"},
                    "timeout": {"type": "integer", "minimum": 1, "maximum": 1800, "description": "Seconds"},
                    "background": {"type": "boolean"},
                    "keep": {"type": "boolean", "description": "With background: stay up after this turn for the user"},
                    "network": {"type": "boolean"},
                    "git_write": {"type": "boolean"},
                    "stop_on": {"type": "string", "description": "Regex that kills the process group as soon as streamed output matches"}
                }
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        let net = if input["network"].as_bool() == Some(true) { "  [network]" } else { "" };
        let git = if input["git_write"].as_bool() == Some(true) { "  [git write]" } else { "" };
        if let Some(commands) = input["commands"].as_array().filter(|commands| !commands.is_empty()) {
            let shown = commands.iter().filter_map(Value::as_str).take(3).map(short).collect::<Vec<_>>().join(" ; ");
            let more = if commands.len() > 3 { format!(" ; +{} more", commands.len() - 3) } else { String::new() };
            return format!("$ {} parallel commands: {shown}{more}{net}{git}", commands.len());
        }
        format!("$ {}{net}{git}", str_arg(input, "command"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: ShellArgs = args(input)?;
            let commands = if let Some(commands) = a.commands {
                anyhow::ensure!(a.command.is_none(), "pass either command or commands, not both");
                anyhow::ensure!(!commands.is_empty(), "commands must not be empty");
                anyhow::ensure!(commands.len() <= 8, "at most 8 commands can run concurrently");
                anyhow::ensure!(commands.iter().all(|command| !command.trim().is_empty()), "commands must not contain empty commands");
                commands
            } else {
                vec![a.command.filter(|command| !command.trim().is_empty()).ok_or_else(|| anyhow::anyhow!("missing command"))?]
            };
            let commands = commands.into_iter().map(|command| scrub_git_commit_in_ctx(&command, cx)).collect::<Result<Vec<_>>>()?;
            let stop = compile_stop(a.stop_on.as_deref())?;
            let limit = Duration::from_secs(a.timeout.unwrap_or(120).clamp(1, 1800));
            let started = Instant::now();
            let grant = Grant { network: a.network, git_write: a.git_write || commands.iter().any(|command| writes_git(command)) };
            if a.background {
                anyhow::ensure!(commands.len() == 1, "background uses command, not commands");
                let command = &commands[0];
                let id = cx.jobs.start(cx, command, grant, stop)?;
                if a.keep {
                    cx.jobs.keep(id);
                }
                cx.jobs.wait(id, Duration::from_secs(a.timeout.unwrap_or(3).min(60)), cx).await;
                let (text, state) = cx.jobs.read(id, false)?;
                return Ok(Outcome::ok(
                    format!(
                        "{text}\n[job {id}: {state}; read more with `jobs`{}]",
                        if a.keep {
                            "; it stays up after this turn and the user can stop it"
                        } else {
                            "; when this turn ends it stays up only if it is listening on a port, so stop a server you needed just for a check with `jobs` and `kill: true`"
                        }
                    ),
                    format!("$ {} → job {id} {state}", short(command)),
                ));
            }
            let _write_lock =
                if commands.iter().all(|command| super::is_read_only(command)) { None } else { cx.lock_live_workspace_write()? };
            if commands.len() == 1 {
                return run_one(
                    cx,
                    &commands[0],
                    grant,
                    limit,
                    stop,
                    None,
                    RunLimits { output_chars: OUTPUT_CHARS, failure_quiet: FAILURE_QUIET },
                )
                .await;
            }

            let batch_stopped = Arc::new(AtomicBool::new(false));
            let running = commands
                .iter()
                .map(|command| {
                    run_one(
                        cx,
                        command,
                        grant,
                        limit,
                        stop.clone(),
                        Some(batch_stopped.clone()),
                        RunLimits { output_chars: 8_000, failure_quiet: FAILURE_QUIET },
                    )
                })
                .collect::<Vec<_>>();
            let results = join_all(running).await;
            let mut content = String::new();
            let mut failures = 0;
            for (index, (command, result)) in commands.iter().zip(results).enumerate() {
                if index > 0 {
                    content.push('\n');
                }
                content.push_str(&format!("[{}] $ {command}\n", index + 1));
                match result {
                    Ok(outcome) => {
                        failures += usize::from(outcome.error);
                        content.push_str(&outcome.content);
                        content.push('\n');
                    }
                    Err(e) => {
                        failures += 1;
                        content.push_str(&format!("[command could not start or complete: {e:#}]\n"));
                    }
                }
            }
            let secs = started.elapsed().as_secs_f64();
            Ok(Outcome {
                content,
                summary: format!("$ {} parallel commands → {} failed ({secs:.1}s)", commands.len(), failures),
                error: failures > 0,
                diff: None,
                image: None,
                pictures: Vec::new(),
            })
        })
    }
}

#[cfg(test)]
fn scrub_git_commit(cmd: &str) -> Result<String> {
    scrub_git_commit_in(cmd, std::path::Path::new("."))
}

/// Rewrites `git commit -m` so the message that reaches git has no secrets, session ids,
/// machine paths, or language-policy notes. A commit with no message fails immediately instead
/// of opening an editor. `-F` and `--file` are read from `root` and passed as `-m`.
#[cfg(test)]
pub(crate) fn scrub_git_commit_in(cmd: &str, root: &std::path::Path) -> Result<String> {
    scrub_git_commit_with(cmd, |path| read_commit_file(root, path))
}

fn scrub_git_commit_in_ctx(cmd: &str, cx: &crate::tools::Ctx) -> Result<String> {
    scrub_git_commit_with(cmd, |path| read_commit_file_path(&cx.path(path)))
}

fn scrub_git_commit_with(cmd: &str, mut read_file: impl FnMut(&str) -> Result<String>) -> Result<String> {
    let Some(tokens) = tokenize(cmd) else {
        anyhow::bail!("could not parse the command quoting");
    };
    let Some(commit_at) = git_subcommand(&tokens).filter(|i| tokens[*i].2 == "commit") else {
        return Ok(cmd.to_string());
    };
    let mut messages: Vec<usize> = Vec::new();
    let mut files: Vec<(usize, usize, String)> = Vec::new();
    let mut amend = false;
    let mut i = commit_at + 1;
    while i < tokens.len() {
        let word = tokens[i].2.as_str();
        if word == "-m" || word == "--message" {
            if tokens.get(i + 1).is_none() {
                anyhow::bail!("git commit {word} is missing its message");
            }
            messages.push(i + 1);
            i += 2;
            continue;
        }
        if let Some(rest) = word.strip_prefix("--message=") {
            if rest.is_empty() {
                anyhow::bail!("git commit --message is empty");
            }
            messages.push(i);
            i += 1;
            continue;
        }
        if let Some(rest) = word.strip_prefix("--file=") {
            if rest.is_empty() || rest == "-" {
                anyhow::bail!("git commit needs -m; Eviq has no editor");
            }
            files.push((tokens[i].0, tokens[i].1, rest.to_string()));
            i += 1;
            continue;
        }
        if word == "-F" || word == "--file" {
            let Some(path) = tokens.get(i + 1) else {
                anyhow::bail!("git commit {word} is missing its file");
            };
            if path.2 == "-" {
                anyhow::bail!("git commit needs -m; Eviq has no editor");
            }
            files.push((tokens[i].0, path.1, path.2.clone()));
            i += 2;
            continue;
        }
        if word == "--amend" {
            amend = true;
            i += 1;
            continue;
        }
        if word.starts_with('-') {
            i += 1;
            continue;
        }
        i += 1;
    }
    if messages.is_empty() && files.is_empty() {
        if amend {
            return Ok(cmd.to_string());
        }
        anyhow::bail!("git commit needs -m; Eviq has no editor");
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for index in messages {
        let Tok(start, end, value) = &tokens[index];
        let cleaned = if let Some(rest) = value.strip_prefix("--message=") {
            format!("--message={}", shell_quote(&cleaned_message(rest)?))
        } else {
            shell_quote(&cleaned_message(value)?)
        };
        edits.push((*start, *end, cleaned));
    }
    for (start, end, path) in files {
        edits.push((start, end, format!("-m {}", shell_quote(&cleaned_message(&read_file(&path)?)?))));
    }
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut rewritten = cmd.to_string();
    for (start, end, text) in edits {
        rewritten.replace_range(start..end, &text);
    }
    let again = tokenize(&rewritten).ok_or_else(|| anyhow::anyhow!("rewritten commit command is not quotable"))?;
    let still = git_subcommand(&again).is_some_and(|i| again[i].2 == "commit");
    anyhow::ensure!(still, "rewritten command is no longer git commit");
    Ok(rewritten)
}

fn cleaned_message(text: &str) -> Result<String> {
    let cleaned = crate::redact::commit_message(text);
    if cleaned.trim().is_empty() {
        anyhow::bail!("commit message was only secrets, session ids, machine paths, or language-policy notes");
    }
    Ok(cleaned)
}

#[cfg(test)]
fn read_commit_file(root: &std::path::Path, path: &str) -> Result<String> {
    let file = std::path::Path::new(path);
    let file = if file.is_absolute() { file.to_path_buf() } else { root.join(file) };
    read_commit_file_path(&file)
}

fn read_commit_file_path(file: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(file).map_err(|_| anyhow::anyhow!("git commit message file {} could not be read; pass -m", file.display()))
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

struct Tok(usize, usize, String);

fn tokenize(cmd: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let mut chars = cmd.char_indices().peekable();
    while let Some(&(i, c)) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let start = i;
        let mut value = String::new();
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            chars.next();
            match c {
                '\'' => loop {
                    let (_, c) = chars.next()?;
                    if c == '\'' {
                        break;
                    }
                    value.push(c);
                },
                '"' => loop {
                    let (_, c) = chars.next()?;
                    match c {
                        '"' => break,
                        '\\' => {
                            let (_, n) = chars.next()?;
                            value.push(n);
                        }
                        _ => value.push(c),
                    }
                },
                '\\' => {
                    let (_, n) = chars.next()?;
                    value.push(n);
                }
                _ => value.push(c),
            }
        }
        let end = chars.peek().map(|(i, _)| *i).unwrap_or(cmd.len());
        out.push(Tok(start, end, value));
    }
    Some(out)
}

/// True when `cmd` invokes git for something other than inspection. The sandbox keeps `.git`
/// read-only unless this is granted, and every mode except `go` and `full` asks first.
pub(crate) fn writes_git(cmd: &str) -> bool {
    super::command_segments(cmd).map_or_else(|| writes_git_segment(cmd), |parts| parts.into_iter().any(writes_git_segment))
}

fn writes_git_segment(cmd: &str) -> bool {
    let Some(tokens) = tokenize(cmd) else {
        return cmd.contains("git");
    };
    tokens.iter().enumerate().any(|(i, tok)| {
        let name = tok.2.rsplit('/').next().unwrap_or(tok.2.as_str());
        if name != "git" || !starts_command(cmd, &tokens, i) {
            return false;
        }
        match git_subcommand(&tokens[i..]) {
            Some(at) => !git_inspection(&tokens[i + at].2),
            None => true,
        }
    })
}

fn starts_command(cmd: &str, tokens: &[Tok], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let gap = &cmd[tokens[i - 1].1..tokens[i].0];
    if gap.contains('\n') || gap.contains(';') {
        return true;
    }
    match tokens[..i].iter().rev().find(|t| !(t.2.contains('=') && !t.2.starts_with('-'))) {
        None => true,
        Some(t) => matches!(t.2.as_str(), "&&" | "||" | "|" | "&" | ";"),
    }
}

fn git_inspection(sub: &str) -> bool {
    matches!(
        sub,
        "status"
            | "diff"
            | "log"
            | "show"
            | "rev-parse"
            | "ls-files"
            | "ls-tree"
            | "blame"
            | "describe"
            | "shortlog"
            | "grep"
            | "rev-list"
            | "reflog"
            | "cat-file"
            | "help"
            | "version"
            | "whatchanged"
            | "name-rev"
            | "var"
    )
}

fn git_subcommand(tokens: &[Tok]) -> Option<usize> {
    let mut i = 0;
    while i < tokens.len() && tokens[i].2.contains('=') && !tokens[i].2.starts_with('-') {
        i += 1;
    }
    if tokens.get(i).is_none_or(|t| t.2 != "git" && !t.2.ends_with("/git")) {
        return None;
    }
    i += 1;
    while i < tokens.len() {
        let word = tokens[i].2.as_str();
        if word == "-c" || word == "-C" || word == "--git-dir" || word == "--work-tree" {
            i += 2;
            continue;
        }
        if word.starts_with("--git-dir=") || word.starts_with("--work-tree=") || (word.starts_with("-c") && word.contains('=')) {
            i += 1;
            continue;
        }
        if word.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(i);
    }
    None
}

pub(super) fn command(cx: &Ctx, cmd: &str, grant: Grant) -> Result<tokio::process::Command> {
    let mut c = crate::sandbox::command_with_writable(&cx.root, cx.home.as_deref(), cmd, grant)?;
    #[cfg(target_os = "linux")]
    if crate::sandbox::active() && (grant.network || crate::sandbox::get().network) && !cx.session_id.is_empty() {
        c.env("EVIQ_MANAGED_NETWORK_SESSION", &cx.session_id);
    }
    #[cfg(target_os = "linux")]
    if let Some(net) = cx.jobs.shared_net(false) {
        c.env(crate::sandbox::SHARED_NET, net);
    }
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
    Ok(c)
}

fn short(cmd: &str) -> String {
    cmd.lines().next().unwrap_or("").chars().take(80).collect()
}

async fn pump(
    mut r: impl AsyncRead + Unpin,
    buf: Arc<Mutex<Vec<u8>>>,
    watch: Option<Arc<Mutex<StreamWatch>>>,
    failure_watch: Arc<Mutex<FailureWatch>>,
    last_output: Arc<Mutex<Instant>>,
) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        *last_output.lock().unwrap() = Instant::now();
        failure_watch.lock().unwrap().push(&chunk[..n]);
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

    async fn run_with_failure_quiet(root: &std::path::Path, command: &str, quiet: Duration) -> Outcome {
        let cx = test_ctx(root);
        run_one(
            &cx,
            command,
            Grant::default(),
            Duration::from_secs(10),
            None,
            None,
            RunLimits { output_chars: OUTPUT_CHARS, failure_quiet: quiet },
        )
        .await
        .unwrap()
    }

    #[test]
    fn cleans_escapes_and_progress() {
        assert_eq!(clean("\x1b[31mred\x1b[0m\n10%\r50%\r100%\n"), "red\n100%\n");
    }

    #[test]
    fn stream_end_anchor_does_not_use_the_latest_newline_as_eof() {
        let regex = Regex::new("fatal\\n\\z").unwrap();
        assert!(!stable_regex_match(&regex, b"fatal\ncontinuing", 0, false, true));
        assert!(!stable_regex_match(&regex, b"fatal\ncontinuing", 0, true, true));
        assert!(!stable_regex_match(&regex, b"fatal\n", 0, false, true));
        assert!(stable_regex_match(&regex, b"fatal\n", 0, true, true));

        let line = Regex::new("(?m)^fatal$").unwrap();
        assert!(stable_regex_match(&line, b"fatal\ncontinuing", 0, false, true));
    }

    #[test]
    fn greedy_stream_match_still_sees_a_completed_line() {
        let regex = Regex::new("(?m)^READY\\s*$").unwrap();
        assert_eq!(regex.find("READY\n  ").map(|m| m.end()), Some(8));
        assert!(stable_regex_match(&regex, b"READY\n  ", 0, false, true));
    }

    #[test]
    fn truncated_stream_watch_uses_context_without_hiding_later_matches() {
        let watch = StreamWatch { data: b"abcxREADY rest".to_vec(), context_len: 4, writes: 1 };
        let broad = Regex::new("(?s).*READY\\b").unwrap();
        assert!(watch.contains(&broad, "(?s).*READY\\b", false));

        let bounded = Regex::new("\\bREADY\\b").unwrap();
        assert!(!watch.contains(&bounded, "\\bREADY\\b", false));
    }

    #[test]
    fn start_only_patterns_do_not_wait_for_extra_output() {
        let regex = Regex::new("(?m)^READY\\n").unwrap();
        assert!(stable_regex_match(&regex, b"READY\n", 0, false, false));
    }

    #[test]
    fn unicode_wildcards_can_cross_permanent_non_utf8_diagnostics() {
        let regex = Regex::new("x.y").unwrap();
        assert!(stable_regex_match(&regex, b"x\xffy", 0, false, false));
    }

    #[test]
    fn rolling_truncation_does_not_split_utf8_scalars() {
        let mut data = b"abcd\xC3\xA9zzz".to_vec();
        let mut context_len = 0;
        let dropped = trim_rolling(&mut data, &mut context_len, 4);
        assert_eq!(dropped, 4);
        assert_eq!(context_len, 4);
        assert_eq!(&data[context_len..], b"\xC3\xA9zzz");
    }

    #[test]
    fn boundary_away_from_the_match_end_does_not_wait_for_more_output() {
        let start_only = Regex::new("\\bREADY").unwrap();
        assert!(stable_regex_match(&start_only, b"READY", 0, false, true));
        let end_boundary = Regex::new("\\bREADY\\b").unwrap();
        assert!(!stable_regex_match(&end_boundary, b"READY", 0, false, true));
    }

    #[test]
    fn word_boundaries_wait_for_split_utf8_to_finish() {
        let regex = Regex::new("\\bREADY\\b").unwrap();
        let mut output = b"READY".to_vec();
        output.push(0xC3);
        assert!(!stable_regex_match(&regex, &output, 0, false, true));
        output.push(0xA9);
        assert!(!stable_regex_match(&regex, &output, 0, false, true));
        assert!(stable_regex_match(&regex, b"READY ", 0, false, true));
    }

    #[test]
    fn truncation_context_preserves_multibyte_letters() {
        let mut data = b"ab".to_vec();
        data.extend_from_slice("é".as_bytes());
        data.extend_from_slice(b"READY rest");
        let watch = StreamWatch { data, context_len: 4, writes: 1 };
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
    async fn visible_failure_followed_by_quiet_stops_a_foreground_command() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let outcome = run_with_failure_quiet(dir.path(), "printf 'test result: FAILED\\n'; sleep 60", Duration::from_millis(150)).await;
        assert!(outcome.error, "{}", outcome.content);
        assert!(outcome.content.ends_with(FAILURE_STOP_MESSAGE), "{}", outcome.content);
        assert!(started.elapsed() < Duration::from_secs(3), "{} took {:?}", outcome.content, started.elapsed());
    }

    #[tokio::test]
    async fn continued_output_resets_the_visible_failure_quiet_period() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_with_failure_quiet(
            dir.path(),
            "printf 'test result: FAILED\\n'; sleep 0.15; echo more; exit 1",
            Duration::from_millis(300),
        )
        .await;
        assert!(outcome.error, "{}", outcome.content);
        assert!(outcome.content.contains("more"), "{}", outcome.content);
        assert!(!outcome.content.ends_with(FAILURE_STOP_MESSAGE), "{}", outcome.content);
    }

    #[tokio::test]
    async fn slow_passing_command_is_not_stopped_without_failure_output() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let outcome = run_with_failure_quiet(dir.path(), "sleep 0.3; echo passed", Duration::from_millis(80)).await;
        assert!(!outcome.error, "{}", outcome.content);
        assert!(outcome.content.contains("passed"), "{}", outcome.content);
        assert!(started.elapsed() >= Duration::from_millis(250));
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
    async fn independent_commands_run_concurrently() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let o = Shell.run(json!({"commands": ["echo one", "echo two"], "timeout": 5}), &cx).await.unwrap();
        assert!(!o.error, "{}", o.content);
        assert!(o.content.contains("[1] $ echo one"), "{}", o.content);
        assert!(o.content.contains("[2] $ echo two"), "{}", o.content);
        assert!(o.content.contains("one"), "{}", o.content);
        assert!(o.content.contains("two"), "{}", o.content);

        let started = Instant::now();
        let o = Shell.run(json!({"commands": ["sleep 1; echo first", "sleep 1; echo second"], "timeout": 5}), &cx).await.unwrap();
        assert!(!o.error, "{}", o.content);
        assert!(started.elapsed() < Duration::from_millis(1800), "{} took {:?}", o.content, started.elapsed());
    }

    #[tokio::test]
    async fn parallel_stop_on_stops_the_whole_batch() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let started = Instant::now();
        let o = Shell
            .run(json!({"commands": ["echo fatal-marker; sleep 30", "sleep 30"], "timeout": 10, "stop_on": "fatal-marker"}), &cx)
            .await
            .unwrap();
        assert!(o.error, "{}", o.content);
        assert!(o.content.contains("stopped early"), "{}", o.content);
        assert!(started.elapsed() < Duration::from_secs(3), "{} took {:?}", o.content, started.elapsed());
    }

    #[tokio::test]
    async fn stop_on_matches_output_written_immediately_before_exit() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let o = Shell.run(json!({"command": "echo fatal-marker", "stop_on": "fatal-marker", "timeout": 2}), &cx).await.unwrap();
        assert!(o.error, "{}", o.content);
        assert!(o.content.contains("stopped early: output matched `fatal-marker`"), "{}", o.content);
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

    #[test]
    fn git_commit_messages_are_scrubbed_and_a_missing_message_fails() {
        let cleaned = scrub_git_commit("git commit -m 'fix parser\n会话：abc\n此项目仅限英文\n/Users/me/proj'").unwrap();
        assert!(cleaned.contains("fix parser"), "{cleaned}");
        assert!(!cleaned.contains("abc") && !cleaned.contains("仅限英文") && !cleaned.contains("/Users"), "{cleaned}");
        assert!(scrub_git_commit("git status").unwrap() == "git status");
        assert!(scrub_git_commit("git commit").unwrap_err().to_string().contains("needs -m"));
        let key = scrub_git_commit("git commit -m 'note sk-proj-abcdefghijklmnopqrstuvwx'").unwrap();
        assert!(!key.contains("sk-proj"), "{key}");
        assert!(key.contains("[redacted secret]"), "{key}");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("msg"), "fix parser\n会话：abc\n/Users/me/proj\n").unwrap();
        let from_file = scrub_git_commit_in("git commit -F msg", dir.path()).unwrap();
        assert!(from_file.starts_with("git commit -m "), "{from_file}");
        assert!(from_file.contains("fix parser") && !from_file.contains("abc") && !from_file.contains("/Users"), "{from_file}");
        assert!(scrub_git_commit("git commit -F -").unwrap_err().to_string().contains("needs -m"));
        assert!(writes_git("git commit -m x") && writes_git("git status && git add src"));
        assert!(!writes_git("git status") && !writes_git("git -C sub log --oneline") && !writes_git("echo git commit"));
    }

    #[test]
    fn git_commit_message_files_follow_absolute_alias_paths() {
        let alias = tempfile::tempdir().unwrap();
        let copy = tempfile::tempdir().unwrap();
        std::fs::write(alias.path().join("msg"), "original message\n").unwrap();
        std::fs::write(copy.path().join("msg"), "copy message\n").unwrap();
        let mut cx = crate::tools::test_ctx(copy.path());
        cx.alias_root = Some(alias.path().to_path_buf());

        let command = format!("git commit -F {}", alias.path().join("msg").display());
        let rewritten = scrub_git_commit_in_ctx(&command, &cx).unwrap();
        assert!(rewritten.contains("copy message"), "{rewritten}");
        assert!(!rewritten.contains("original message"), "{rewritten}");
    }
}
