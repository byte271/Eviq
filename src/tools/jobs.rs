//! Background processes: dev servers, watchers and long test runs that outlive a single call.
//! Each job runs in its own process group and is killed with Eviq.

use std::fmt::Write as _;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use regex::Regex;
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
    /// Whether the agent asked for this to stay up after its turn, for the user to use.
    keep: bool,
}

/// A running job as the user sees it: what it is, and the ports it is listening on.
#[derive(Clone, PartialEq, serde::Serialize)]
pub struct Service {
    pub id: usize,
    pub command: String,
    pub ports: Vec<u16>,
    pub keep: bool,
    /// Whether the user's browser can reach the ports: they are on this machine's own network, or
    /// the sandbox's are passed through.
    pub reachable: bool,
    pub started: u64,
}

/// TCP ports the processes of group `pgid` listen on, and whether they share our network.
#[cfg(target_os = "linux")]
fn listening(pgid: i32) -> (Vec<u16>, Option<i32>) {
    use std::collections::BTreeSet;
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<i32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        // Fields after the parenthesised command name: state, parent, process group.
        let group = stat.rsplit_once(") ").and_then(|(_, rest)| rest.split(' ').nth(2)).and_then(|g| g.parse::<i32>().ok());
        if group == Some(pgid) {
            pids.push(pid);
        }
    }
    let mut ports = BTreeSet::new();
    let own = std::fs::read_link("/proc/self/ns/net").ok();
    let mut inside = None;
    for pid in pids {
        let sockets: BTreeSet<String> = std::fs::read_dir(format!("/proc/{pid}/fd"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|fd| std::fs::read_link(fd.path()).ok())
            .filter_map(|link| link.to_str()?.strip_prefix("socket:[")?.strip_suffix(']').map(str::to_owned))
            .collect();
        if sockets.is_empty() {
            continue;
        }
        let net = std::fs::read_link(format!("/proc/{pid}/ns/net")).ok();
        for table in ["tcp", "tcp6"] {
            let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/net/{table}")) else { continue };
            for line in text.lines().skip(1) {
                let fields: Vec<&str> = line.split_whitespace().collect();
                // 0A is TCP_LISTEN; the local address is `hex-ip:hex-port`, the inode is field 9.
                if fields.len() > 9
                    && fields[3] == "0A"
                    && sockets.contains(fields[9])
                    && let Some(port) = fields[1].rsplit_once(':').and_then(|(_, port)| u16::from_str_radix(port, 16).ok())
                {
                    ports.insert(port);
                    if net != own {
                        inside = Some(pid);
                    }
                }
            }
        }
    }
    (ports.into_iter().collect(), inside)
}

/// Starts the helper that carries this machine's `127.0.0.1:port` to the same port inside the
/// network of sandboxed process `pid`.
fn pass(pid: i32, port: u16) -> Option<std::process::Child> {
    std::process::Command::new(std::env::current_exe().ok()?)
        .args(["__pass", &pid.to_string(), &port.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

/// The helper itself. It takes the port on this machine first, then joins the sandbox's network,
/// so each connection it accepts here is answered by one it makes in there. Must run before any
/// other thread exists: joining a user namespace needs a single-threaded process.
#[cfg(target_os = "linux")]
pub fn pass_main(args: &[String]) -> ! {
    use std::os::fd::AsRawFd;
    let run = || -> std::io::Result<()> {
        let bad = || std::io::Error::other("usage");
        let (pid, port): (i32, u16) = match args {
            [pid, port] => (pid.parse().map_err(|_| bad())?, port.parse().map_err(|_| bad())?),
            _ => return Err(bad()),
        };
        // SAFETY: plain syscalls on descriptors this function owns.
        unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))?;
        for (name, kind) in [("user", libc::CLONE_NEWUSER), ("net", libc::CLONE_NEWNET)] {
            let ns = std::fs::File::open(format!("/proc/{pid}/ns/{name}"))?;
            let same =
                std::fs::read_link(format!("/proc/self/ns/{name}")).ok() == std::fs::read_link(format!("/proc/{pid}/ns/{name}")).ok();
            if !same && unsafe { libc::setns(ns.as_raw_fd(), kind) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            std::thread::spawn(move || {
                let Ok(inner) = std::net::TcpStream::connect(("127.0.0.1", port)).or_else(|_| std::net::TcpStream::connect(("::1", port)))
                else {
                    return;
                };
                let (Ok(mut from), Ok(mut to)) = (conn.try_clone(), inner.try_clone()) else { return };
                let (mut conn, mut inner) = (conn, inner);
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut inner);
                    let _ = inner.shutdown(std::net::Shutdown::Write);
                });
                let _ = std::io::copy(&mut to, &mut conn);
                let _ = conn.shutdown(std::net::Shutdown::Write);
            });
        }
        Ok(())
    };
    std::process::exit(if run().is_ok() { 0 } else { 1 })
}

/// Elsewhere the ports are read from what the server printed, such as `http://localhost:8000`.
#[cfg(not(target_os = "linux"))]
fn listening(_: i32) -> (Vec<u16>, Option<i32>) {
    (Vec::new(), None)
}

fn printed_ports(output: &str) -> Vec<u16> {
    static URL: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1?\]):(\d{2,5})\b").unwrap());
    let mut ports: Vec<u16> = URL.captures_iter(output).filter_map(|found| found[1].parse().ok()).collect();
    ports.sort_unstable();
    ports.dedup();
    ports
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
            crate::reaper::kill(pgid);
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
    /// Set by the desktop app: a server inside the sandbox is passed through to the same port on
    /// this machine's loopback, so the user can open it. Nothing is opened the other way.
    pass_through: AtomicBool,
    passes: Mutex<std::collections::HashMap<(usize, u16), std::process::Child>>,
    /// The session's offline network, made when the first job starts. See `sandbox::hold_net`.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    net: Mutex<Option<(std::process::Child, String)>>,
}

impl Jobs {
    pub fn any_running(&self) -> bool {
        self.list.lock().unwrap().iter_mut().any(|j| j.poll().is_none())
    }

    /// Marks job `id` to stay up after the turn that started it.
    pub fn keep(&self, id: usize) {
        if let Some(job) = self.list.lock().unwrap().iter_mut().find(|j| j.id == id) {
            job.keep = true;
        }
    }

    pub fn kept_running(&self) -> bool {
        self.list.lock().unwrap().iter_mut().any(|j| j.keep && j.poll().is_none())
    }

    /// Ends the turn's jobs. One the agent asked to keep stays, and so does one it left listening on
    /// a port: it had the chance to stop a server it no longer needed, so a live one is for the user.
    pub fn end_turn(&self) {
        for service in self.services().into_iter().filter(|service| !service.ports.is_empty()) {
            self.keep(service.id);
        }
        for job in self.list.lock().unwrap().iter_mut().filter(|j| !j.keep) {
            job.kill();
        }
    }

    pub fn kill(&self, id: usize) {
        if let Some(job) = self.list.lock().unwrap().iter_mut().find(|j| j.id == id) {
            job.kill();
        }
    }

    /// The jobs still running, with the ports each listens on.
    pub fn services(&self) -> Vec<Service> {
        let mut list = self.list.lock().unwrap();
        let mut passes = self.passes.lock().unwrap();
        let mut live = Vec::new();
        let found = list
            .iter_mut()
            .filter_map(|j| (j.poll().is_none() && j.pgid.is_some()).then_some(j))
            .map(|j| {
                let (mut ports, inside) = listening(j.pgid.unwrap_or_default());
                if ports.is_empty() && cfg!(not(target_os = "linux")) {
                    ports = printed_ports(&j.out.lock().unwrap().since(0).0);
                }
                let mut reachable = inside.is_none();
                if let Some(pid) = inside.filter(|_| self.pass_through.load(Ordering::SeqCst)) {
                    reachable = true;
                    for port in &ports {
                        let key = (j.id, *port);
                        live.push(key);
                        let up = match passes.get_mut(&key) {
                            Some(child) => child.try_wait().is_ok_and(|status| status.is_none()),
                            None => pass(pid, *port).map(|child| passes.insert(key, child)).is_some(),
                        };
                        reachable &= up;
                    }
                }
                Service { id: j.id, command: j.command.clone(), ports, keep: j.keep, reachable, started: j.started.elapsed().as_secs() }
            })
            .collect();
        passes.retain(|key, child| {
            let keep = live.contains(key) && child.try_wait().is_ok_and(|status| status.is_none());
            if !keep {
                let _ = child.kill();
                let _ = child.wait();
            }
            keep
        });
        found
    }

    /// Names the offline network sandboxed commands of this session share, making it if `make`.
    #[cfg(target_os = "linux")]
    pub fn shared_net(&self, make: bool) -> Option<String> {
        use std::io::BufRead;
        let mut net = self.net.lock().unwrap();
        if let Some((child, tag)) = net.as_mut() {
            return child.try_wait().is_ok_and(|status| status.is_none()).then(|| tag.clone());
        }
        if !make || !crate::sandbox::active() {
            return None;
        }
        let mut child = std::process::Command::new(std::env::current_exe().ok()?)
            .arg("__sandbox-net")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        let ready = std::io::BufReader::new(child.stdout.take()?).read_line(&mut line).is_ok() && line.trim() == "ready";
        let identity = std::fs::read_link(format!("/proc/{}/ns/net", child.id())).ok().and_then(|link| link.to_str().map(str::to_owned));
        let Some(identity) = identity.filter(|_| ready) else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        let tag = format!("{}:{identity}", child.id());
        *net = Some((child, tag.clone()));
        Some(tag)
    }

    pub fn pass_through(&self) {
        self.pass_through.store(true, Ordering::SeqCst);
    }

    pub fn start(&self, cx: &Ctx, cmd: &str, grant: crate::sandbox::Grant, stop: Option<(Regex, String)>) -> Result<usize> {
        #[cfg(target_os = "linux")]
        self.shared_net(true);
        let mut child = crate::reaper::spawn_async(&mut command(cx, cmd, grant)?)?;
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
                        crate::reaper::kill(pgid);
                    }
                }
            });
        }
        let mut list = self.list.lock().unwrap();
        let id = list.last().map_or(1, |j| j.id + 1);
        list.push(Job {
            id,
            command: cmd.to_string(),
            child,
            pgid,
            out,
            read: 0,
            started: Instant::now(),
            status: None,
            stopped,
            keep: false,
        });
        Ok(id)
    }

    /// Output produced since the last read, and the job's state.
    pub fn read(&self, id: usize, kill: bool) -> Result<(String, String)> {
        let mut list = self.list.lock().unwrap();
        let Some(job) = list.iter_mut().find(|j| j.id == id) else { bail!("no job {id}") };
        if kill {
            job.kill();
        }
        let (text, lost, end, all_output) = {
            let output = job.out.lock().unwrap();
            let (text, lost) = output.since(job.read);
            (text, lost, output.end(), output.since(0).0)
        };
        job.read = end;
        let mut text = clip(&clean(&text), READ_CHARS);
        if lost {
            text.insert_str(0, "[older output discarded]\n");
        }
        let state = job.state();
        let state = if crate::brief::output_shows_failure(&all_output) { format!("{state} [output reports failure]") } else { state };
        Ok((text, state))
    }

    pub fn summary(&self) -> String {
        let mut list = self.list.lock().unwrap();
        let mut out = String::new();
        for j in list.iter_mut() {
            let state = j.state();
            let kept = if j.keep { "  kept after the turn" } else { "" };
            let _ = writeln!(out, "job {}  {state}{kept}  $ {}", j.id, j.command);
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
    keep: bool,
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
             started once you no longer need them. Jobs end with your turn; `keep: true` leaves this \
             one up afterwards for the user, who sees its port and can stop it.",
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "integer"},
                    "wait": {"type": "integer", "minimum": 0, "maximum": 1800, "description": "Seconds"},
                    "kill": {"type": "boolean"},
                    "keep": {"type": "boolean", "description": "Leave it running after this turn for the user"},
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
            if a.keep && !a.kill {
                cx.jobs.keep(id);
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

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_listening_server_reports_its_port_and_outlives_the_turn_until_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let server = cx.jobs.start(&cx, &format!("exec python3 -m http.server {port} --bind 127.0.0.1"), Default::default(), None).unwrap();
        let other = cx.jobs.start(&cx, "sleep 30", Default::default(), None).unwrap();
        let mut found = Vec::new();
        for _ in 0..100 {
            found = cx.jobs.services();
            if found.iter().any(|s| s.id == server && s.ports == [port]) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let service = found.iter().find(|s| s.id == server).unwrap();
        assert_eq!((service.ports.as_slice(), service.keep, service.reachable), (&[port][..], false, true));
        assert!(found.iter().any(|s| s.id == other && s.ports.is_empty() && !s.keep));

        cx.jobs.end_turn();
        cx.jobs.wait(other, Duration::from_secs(2), &cx).await;
        assert!(cx.jobs.kept_running(), "a server left listening survives the end of the turn");
        assert_eq!(cx.jobs.services().iter().map(|s| (s.id, s.keep)).collect::<Vec<_>>(), [(server, true)]);
        cx.jobs.kill(server);
        cx.jobs.wait(server, Duration::from_secs(2), &cx).await;
        assert!(!cx.jobs.kept_running() && cx.jobs.services().is_empty());
    }

    #[test]
    fn ports_are_read_from_what_a_server_printed() {
        assert_eq!(printed_ports("Local: http://localhost:5173/\nListening on 0.0.0.0:8000 and [::]:8000, pid 12"), [5173, 8000]);
    }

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
    async fn reading_a_job_marks_failure_summaries_in_its_state() {
        let dir = tempfile::tempdir().unwrap();
        let cx = test_ctx(dir.path());
        let id = cx.jobs.start(&cx, "printf 'test result: FAILED\\n'; sleep 30", Default::default(), None).unwrap();
        let pattern = Regex::new("test result: FAILED").unwrap();
        cx.jobs.wait_for(id, Duration::from_secs(2), &cx, Some((&pattern, "test result: FAILED"))).await;
        let (text, state) = cx.jobs.read(id, false).unwrap();
        assert!(text.contains("test result: FAILED"), "{text}");
        assert!(state.contains("[output reports failure]"), "{state}");
        cx.jobs.read(id, true).unwrap();
        cx.jobs.wait(id, Duration::from_secs(2), &cx).await;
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
