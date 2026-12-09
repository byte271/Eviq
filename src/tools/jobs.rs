//! Background processes: dev servers, watchers and long test runs that outlive a single call.
//! Each job runs in its own process group and is killed with Eviq.

use std::fmt::Write as _;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use regex::bytes::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

use super::shell::{StreamWatch, clean, command, trim_rolling};
use super::{Ctx, Effect, Outcome, Tool, args, clip, spec};
use crate::message::ToolSpec;

/// Output kept per job; older bytes are discarded so a chatty server cannot exhaust memory.
const KEEP: usize = 1 << 20;
const READ_CHARS: usize = 20_000;

/// Tail of a stream, addressed by absolute byte offset.
#[derive(Default)]
struct Tail {
    data: Vec<u8>,
    dropped: usize,
    context_len: usize,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        self.dropped += trim_rolling(&mut self.data, &mut self.context_len, KEEP);
    }

    fn logical_len(&self) -> usize {
        self.data.len() - self.context_len
    }

    fn end(&self) -> usize {
        self.dropped + self.logical_len()
    }

    fn since(&self, offset: usize) -> (String, bool) {
        let lost = offset < self.dropped;
        let start = self.context_len + offset.max(self.dropped) - self.dropped;
        (String::from_utf8_lossy(&self.data[start.min(self.data.len())..]).into_owned(), lost)
    }

    fn contains(&self, regex: &Regex, raw_pattern: &str) -> bool {
        super::shell::stable_regex_match(regex, &self.data, self.context_len, false, super::shell::right_sensitive(raw_pattern))
    }
}

struct Job {
    id: usize,
    command: String,
    child: Child,
    pgid: Option<i32>,
    out: Arc<Mutex<Tail>>,
    read: usize,
    started: Instant,
    status: Option<ExitStatus>,
    stopped: Arc<AtomicBool>,
}

impl Job {
    fn poll(&mut self) -> Option<ExitStatus> {
        if self.status.is_none() {
            self.status = self.child.try_wait().ok().flatten();
        }
        self.status
    }

    fn kill(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
            crate::reaper::untrack(u32::try_from(pgid).ok());
        }
    }

    fn state(&mut self) -> String {
        match self.poll() {
            None => format!("running {}s", self.started.elapsed().as_secs()),
            Some(s) if self.stopped.load(Ordering::SeqCst) => {
                s.code().map_or_else(|| "stopped early".to_string(), |c| format!("stopped early (exit {c})"))
            }
            Some(s) => s.code().map_or_else(|| "killed".to_string(), |c| format!("exited {c}")),
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.kill();
    }
}

#[derive(Default)]
pub struct Jobs {
    list: Mutex<Vec<Job>>,
}

impl Jobs {
    pub fn any_running(&self) -> bool {
        self.list.lock().unwrap().iter_mut().any(|j| j.poll().is_none())
    }

    pub fn start(&self, cx: &Ctx, cmd: &str, grant: crate::sandbox::Grant, stop: Option<(Regex, String)>) -> Result<usize> {
        let mut child = command(cx, cmd, grant).spawn()?;
        crate::reaper::track(child.id());
        let out = Arc::new(Mutex::new(Tail::default()));
        let watch = stop.is_some().then(|| Arc::new(Mutex::new(StreamWatch::default())));
        let pipes_open = Arc::new(AtomicUsize::new(2));
        tokio::spawn(pump(child.stdout.take().unwrap(), out.clone(), pipes_open.clone(), watch.clone()));
        tokio::spawn(pump(child.stderr.take().unwrap(), out.clone(), pipes_open.clone(), watch.clone()));
        let pgid = child.id().map(|p| p as i32);
        let stopped = Arc::new(AtomicBool::new(false));
        if let Some((regex, raw_pattern)) = stop {
            let watched = watch.clone().expect("stop watcher");
            let stopped = stopped.clone();
            let pipes_open = pipes_open.clone();
            tokio::spawn(async move {
                let mut scanned_write = 0;
                let mut matched = false;
                while pipes_open.load(Ordering::SeqCst) != 0 {
                    matched = {
                        let output = watched.lock().unwrap();
                        if output.writes() == scanned_write {
                            false
                        } else {
                            scanned_write = output.writes();
                            output.contains(&regex, &raw_pattern, false)
                        }
                    };
                    if matched {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                if !matched {
                    // Redirection can close both streams before the next polling tick. Once they are
                    // closed no bytes can still extend an unfinished line, so the final partial output
                    // is stable enough to scan before deciding the watch missed the failure.
                    matched = watched.lock().unwrap().contains(&regex, &raw_pattern, true);
                }
                if matched {
                    stopped.store(true, Ordering::SeqCst);
                    if let Some(pgid) = pgid {
                        unsafe { libc::kill(-pgid, libc::SIGKILL) };
                    }
                }
            });
        }
        let mut list = self.list.lock().unwrap();
        let id = list.last().map_or(1, |j| j.id + 1);
        list.push(Job { id, command: cmd.to_string(), child, pgid, out, read: 0, started: Instant::now(), status: None, stopped });
        Ok(id)
    }

    /// Output produced since the last read, and the job's state.
    pub fn read(&self, id: usize, kill: bool) -> Result<(String, String)> {
        let mut list = self.list.lock().unwrap();
        let Some(job) = list.iter_mut().find(|j| j.id == id) else { bail!("no job {id}") };
        if kill {
            job.kill();
        }
        let (text, lost) = job.out.lock().unwrap().since(job.read);
        job.read = job.out.lock().unwrap().end();
        let mut text = clip(&clean(&text), READ_CHARS);
        if lost {
            text.insert_str(0, "[older output discarded]\n");
        }
        Ok((text, job.state()))
    }

    pub fn summary(&self) -> String {
        let mut list = self.list.lock().unwrap();
        let mut out = String::new();
        for j in list.iter_mut() {
            let state = j.state();
            let _ = writeln!(out, "job {}  {state}  $ {}", j.id, j.command);
        }
        out
    }

    fn done(&self, id: usize) -> bool {
        self.list.lock().unwrap().iter_mut().find(|j| j.id == id).is_none_or(|j| j.poll().is_some())
    }

    fn output_matches_new(&self, id: usize, pattern: (&Regex, &str), scanned_end: &mut usize) -> bool {
        let list = self.list.lock().unwrap();
        list.iter().find(|j| j.id == id).is_some_and(|job| {
            let output = job.out.lock().unwrap();
            let end = output.end();
            if end == *scanned_end {
                false
            } else {
                *scanned_end = end;
                output.contains(pattern.0, pattern.1)
            }
        })
    }

    /// Waits until job `id` exits, output matches `pattern`, `limit` passes, or the call is cancelled.
    pub async fn wait_for(&self, id: usize, limit: Duration, cx: &Ctx, pattern: Option<(&Regex, &str)>) {
        let until = Instant::now() + limit;
        let mut scanned_end = 0;
        while !self.done(id) && Instant::now() < until && !cx.cancel.is_fired() {
            if pattern.is_some_and(|pattern| self.output_matches_new(id, pattern, &mut scanned_end)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits until job `id` exits, `limit` passes, or the call is cancelled.
    pub async fn wait(&self, id: usize, limit: Duration, cx: &Ctx) {
        self.wait_for(id, limit, cx, None).await;
    }
}

async fn pump(mut r: impl AsyncRead + Unpin, out: Arc<Mutex<Tail>>, pipes_open: Arc<AtomicUsize>, watch: Option<Arc<Mutex<StreamWatch>>>) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if let Some(watch) = &watch {
            watch.lock().unwrap().push(&chunk[..n]);
        }
        out.lock().unwrap().push(&chunk[..n]);
    }
    pipes_open.fetch_sub(1, Ordering::SeqCst);
}

pub struct JobsTool;

#[derive(Deserialize)]
struct JobArgs {
    id: Option<usize>,
    #[serde(default)]
    wait: Option<u64>,
    #[serde(default)]
    kill: bool,
    #[serde(default)]
    pattern: Option<String>,
}

impl Tool for JobsTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "jobs",
            "Inspect background jobs started with `shell` and `background: true`. Without `id`, lists \
             jobs. With `id`, returns output produced since your last read of that job and its state; \
             `wait` blocks up to that many seconds for the job to exit first (e.g. a long test run). \
             Set `pattern` to a regular expression so `wait` also returns as soon as matching output \
             appears; use this for server readiness or for failure evidence you can inspect before \
             deciding whether `kill: true` is needed. `kill: true` stops the job. Stop servers you \
             started once you no longer need them.",
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "integer"},
                    "wait": {"type": "integer", "minimum": 0, "maximum": 1800, "description": "Seconds"},
                    "kill": {"type": "boolean"},
                    "pattern": {"type": "string", "description": "Regex that makes wait return as soon as job output matches"}
                }
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        match input.get("id").and_then(Value::as_u64) {
            Some(id) if input.get("kill").and_then(Value::as_bool) == Some(true) => format!("kill job {id}"),
            Some(id) => format!("job {id}"),
            None => "jobs".into(),
        }
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: JobArgs = args(input)?;
            let Some(id) = a.id else {
                let list = cx.jobs.summary();
                let n = list.lines().count();
                return Ok(Outcome::ok(if list.is_empty() { "No jobs.".into() } else { list }, format!("jobs ({n})")));
            };
            let pattern = a
                .pattern
                .as_deref()
                .filter(|pattern| !pattern.trim().is_empty())
                .map(|pattern| {
                    anyhow::ensure!(pattern.len() <= 4096, "jobs pattern regex is too long");
                    Regex::new(pattern).map_err(Into::into)
                })
                .transpose()?;
            if let Some(secs) = a.wait.filter(|_| !a.kill) {
                cx.jobs.wait_for(id, Duration::from_secs(secs.min(1800)), cx, pattern.as_ref().zip(a.pattern.as_deref())).await;
            }
            let (text, state) = cx.jobs.read(id, a.kill)?;
            let lines = text.lines().count();
            let body = if text.trim().is_empty() { "(no new output)".to_string() } else { text };
            Ok(Outcome::ok(format!("{body}\n[job {id}: {state}]"), format!("job {id} → {state} ({lines} new lines)")))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_ctx;

    #[tokio::test]
    async fn background_jobs_stream_and_die() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let id = cx.jobs.start(&cx, "echo one; sleep 0.3; echo two; sleep 30", Default::default(), None).unwrap();
        cx.jobs.wait(id, Duration::from_millis(150), &cx).await;
        let (first, state) = cx.jobs.read(id, false).unwrap();
        assert_eq!((first.trim(), state.starts_with("running")), ("one", true));
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(cx.jobs.read(id, false).unwrap().0.trim(), "two", "only new output");
        cx.jobs.read(id, true).unwrap();
        cx.jobs.wait(id, Duration::from_secs(2), &cx).await;
        assert!(!cx.jobs.any_running());
        let o = JobsTool.run(json!({}), &cx).await.unwrap();
        assert!(o.content.contains("killed"), "{}", o.content);
    }

    #[tokio::test]
    async fn stop_on_kills_background_job_without_polling() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let id = cx
            .jobs
            .start(
                &cx,
                "echo fatal-job-marker; sleep 30",
                Default::default(),
                Some((Regex::new("fatal-job-marker").unwrap(), "fatal-job-marker".into())),
            )
            .unwrap();
        cx.jobs.wait(id, Duration::from_secs(2), &cx).await;
        let (_, state) = cx.jobs.read(id, false).unwrap();
        assert!(state.contains("stopped early"), "{state}");
    }

    #[tokio::test]
    async fn stop_on_scans_final_output_when_streams_close() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let id = cx
            .jobs
            .start(
                &cx,
                "echo fatal-close-marker; exec sleep 30 >/dev/null 2>&1",
                Default::default(),
                Some((Regex::new("fatal-close-marker").unwrap(), "fatal-close-marker".into())),
            )
            .unwrap();
        let started = Instant::now();
        cx.jobs.wait(id, Duration::from_secs(2), &cx).await;
        assert!(started.elapsed() < Duration::from_secs(1));
        let (_, state) = cx.jobs.read(id, false).unwrap();
        assert!(state.contains("stopped early"), "{state}");
    }

    #[tokio::test]
    async fn wait_pattern_returns_before_job_exits() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let id = cx.jobs.start(&cx, "echo READY-NOW; sleep 30", Default::default(), None).unwrap();
        let pattern = Regex::new("READY-NOW").unwrap();
        let started = Instant::now();
        cx.jobs.wait_for(id, Duration::from_secs(10), &cx, Some((&pattern, "READY-NOW"))).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        let (text, state) = cx.jobs.read(id, true).unwrap();
        assert!(text.contains("READY-NOW"), "{text}");
        assert!(state.contains("running") || state.contains("killed"), "{state}");
    }

    #[tokio::test]
    async fn wait_pattern_accepts_a_complete_final_readiness_line() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let id = cx.jobs.start(&cx, "printf 'READY\\n'; sleep 30", Default::default(), None).unwrap();
        let pattern = Regex::new("(?m)^READY\\n").unwrap();
        let started = Instant::now();
        cx.jobs.wait_for(id, Duration::from_secs(10), &cx, Some((&pattern, "(?m)^READY\\n"))).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        cx.jobs.read(id, true).unwrap();
    }

    #[test]
    fn anchored_tail_match_waits_for_a_complete_line() {
        let mut tail = Tail::default();
        let pattern = Regex::new("(?m)^READY$").unwrap();
        tail.push(b"READY");
        assert!(!tail.contains(&pattern, "(?m)^READY$"));
        tail.push(b"x\n");
        assert!(!tail.contains(&pattern, "(?m)^READY$"));
        tail.push(b"READY\n");
        assert!(tail.contains(&pattern, "(?m)^READY$"));
    }

    #[test]
    fn tail_discards_old_output() {
        let mut t = Tail::default();
        t.push(&vec![b'a'; 3 * KEEP]);
        assert_eq!(t.logical_len(), KEEP);
        let (text, lost) = t.since(0);
        assert!(lost && text.len() == KEEP);
    }

    #[test]
    fn truncated_tail_keeps_context_without_hiding_later_matches() {
        let mut t = Tail { data: b"abcxREADY rest".to_vec(), dropped: 4, context_len: 4 };
        let broad = Regex::new("(?s).*READY\\b").unwrap();
        assert!(t.contains(&broad, "(?s).*READY\\b"));

        let bounded = Regex::new("\\bREADY\\b").unwrap();
        assert!(!t.contains(&bounded, "\\bREADY\\b"));
        t.data[3] = b'\n';
        assert!(t.contains(&bounded, "\\bREADY\\b"));
    }
}
