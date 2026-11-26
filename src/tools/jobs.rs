//! Background processes: dev servers, watchers and long test runs that outlive a single call.
//! Each job runs in its own process group and is killed with Eviq.

use std::fmt::Write as _;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

use super::shell::{clean, command};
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
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        if self.data.len() > 2 * KEEP {
            let cut = self.data.len() - KEEP;
            self.data.drain(..cut);
            self.dropped += cut;
        }
    }

    fn end(&self) -> usize {
        self.dropped + self.data.len()
    }

    fn since(&self, offset: usize) -> (String, bool) {
        let lost = offset < self.dropped;
        let start = offset.max(self.dropped) - self.dropped;
        (String::from_utf8_lossy(&self.data[start.min(self.data.len())..]).into_owned(), lost)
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

    pub fn start(&self, cx: &Ctx, cmd: &str, grant: crate::sandbox::Grant) -> Result<usize> {
        let mut child = command(cx, cmd, grant).spawn()?;
        crate::reaper::track(child.id());
        let out = Arc::new(Mutex::new(Tail::default()));
        tokio::spawn(pump(child.stdout.take().unwrap(), out.clone()));
        tokio::spawn(pump(child.stderr.take().unwrap(), out.clone()));
        let mut list = self.list.lock().unwrap();
        let id = list.last().map_or(1, |j| j.id + 1);
        let pgid = child.id().map(|p| p as i32);
        list.push(Job { id, command: cmd.to_string(), child, pgid, out, read: 0, started: Instant::now(), status: None });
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

    /// Waits until job `id` exits, `limit` passes, or the call is cancelled.
    pub async fn wait(&self, id: usize, limit: Duration, cx: &Ctx) {
        let until = Instant::now() + limit;
        while !self.done(id) && Instant::now() < until && !cx.cancel.is_fired() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn pump(mut r: impl AsyncRead + Unpin, out: Arc<Mutex<Tail>>) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        out.lock().unwrap().push(&chunk[..n]);
    }
}

pub struct JobsTool;

#[derive(Deserialize)]
struct JobArgs {
    id: Option<usize>,
    #[serde(default)]
    wait: Option<u64>,
    #[serde(default)]
    kill: bool,
}

impl Tool for JobsTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "jobs",
            "Inspect background jobs started with `shell` and `background: true`. Without `id`, lists \
             jobs. With `id`, returns output produced since your last read of that job and its state; \
             `wait` blocks up to that many seconds for the job to exit first (e.g. a long test run), \
             and `kill: true` stops it. Stop servers you started once you no longer need them.",
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "integer"},
                    "wait": {"type": "integer", "minimum": 0, "maximum": 1800, "description": "Seconds"},
                    "kill": {"type": "boolean"}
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
            if let Some(secs) = a.wait.filter(|_| !a.kill) {
                cx.jobs.wait(id, Duration::from_secs(secs.min(1800)), cx).await;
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
        let id = cx.jobs.start(&cx, "echo one; sleep 0.3; echo two; sleep 30", Default::default()).unwrap();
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

    #[test]
    fn tail_discards_old_output() {
        let mut t = Tail::default();
        t.push(&vec![b'a'; 3 * KEEP]);
        assert_eq!(t.data.len(), KEEP);
        let (text, lost) = t.since(0);
        assert!(lost && text.len() == KEEP);
    }
}
