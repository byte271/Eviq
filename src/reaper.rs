//! The reaper: a small helper process that outlives Eviq just long enough to stop the commands
//! Eviq started. Eviq reports each command's process group over a pipe; when the pipe closes,
//! because Eviq exited, crashed or was killed with SIGKILL, the reaper kills the groups still
//! listed. Nothing is left running in the background after Eviq is gone.

use std::collections::BTreeSet;
use std::io;
use std::process::{Child, Command};
use std::sync::Mutex;
#[cfg(unix)]
use std::{
    io::{BufRead, Write},
    process::{ChildStdin, Stdio},
};

#[cfg(unix)]
static PIPE: Mutex<Option<ChildStdin>> = Mutex::new(None);
/// The same groups, kept here too, for pausing and resuming them.
static GROUPS: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());
#[cfg(windows)]
static JOBS: Mutex<std::collections::BTreeMap<u32, crate::windows_process::Job>> = Mutex::new(std::collections::BTreeMap::new());

pub(crate) fn spawn_async(cmd: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    #[cfg(unix)]
    {
        cmd.process_group(0).spawn()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
        let job = crate::windows_process::Job::new()?;
        let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
        let id = child.id().expect("new child has a process ID");
        if let Err(e) = job.attach(child.raw_handle().expect("new child has a handle"), id) {
            let _ = child.start_kill();
            return Err(e);
        }
        JOBS.lock().unwrap_or_else(|e| e.into_inner()).insert(id, job);
        Ok(child)
    }
}

pub(crate) fn spawn_blocking(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0).spawn()
    }
    #[cfg(windows)]
    {
        use std::os::windows::{io::AsRawHandle, process::CommandExt};
        use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
        let job = crate::windows_process::Job::new()?;
        let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
        if let Err(e) = job.attach(child.as_raw_handle(), child.id()) {
            let _ = child.kill();
            return Err(e);
        }
        JOBS.lock().unwrap_or_else(|e| e.into_inner()).insert(child.id(), job);
        Ok(child)
    }
}

pub(crate) fn kill(pgid: i32) {
    if pgid <= 1 {
        return;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
    #[cfg(windows)]
    if let Some(job) = JOBS.lock().unwrap_or_else(|e| e.into_inner()).get(&(pgid as u32)) {
        job.kill();
    }
}

pub fn groups() -> BTreeSet<u32> {
    GROUPS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Sends `sig` to every command group Eviq is running.
#[cfg(unix)]
pub fn signal(sig: i32) {
    for g in groups().into_iter().filter(|g| *g > 1) {
        // SAFETY: signals a process group Eviq created for one of its commands.
        unsafe {
            libc::kill(-(g as i32), sig);
        }
    }
}

/// Starts the reaper for this process; without one, commands are still stopped on a clean exit.
pub fn start() {
    #[cfg(unix)]
    {
        let Ok(exe) = std::env::current_exe() else { return };
        let child = Command::new(exe).arg("__reaper").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut c) = child {
            *PIPE.lock().unwrap_or_else(|e| e.into_inner()) = c.stdin.take();
        }
    }
}

#[cfg(unix)]
fn send(line: &str) {
    if let Some(p) = PIPE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = writeln!(p, "{line}");
        let _ = p.flush();
    }
}

/// A command started in its own process group `pgid`.
pub fn track(pgid: Option<u32>) {
    if let Some(p) = pgid {
        GROUPS.lock().unwrap_or_else(|e| e.into_inner()).insert(p);
        #[cfg(unix)]
        {
            send(&format!("+{p}"));
            // A command started while Eviq is paused waits with the rest.
            if crate::pressure::paused() && p > 1 {
                // SAFETY: signals the process group just created for this command.
                unsafe {
                    libc::kill(-(p as i32), libc::SIGSTOP);
                }
            }
        }
    }
}

/// The command in group `pgid` has ended.
pub fn untrack(pgid: Option<u32>) {
    if let Some(p) = pgid {
        GROUPS.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
        #[cfg(unix)]
        send(&format!("-{p}"));
        #[cfg(windows)]
        JOBS.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
    }
}

/// Keeps a command's group listed until dropped, however the call that started it ends.
pub struct Tracked(Option<u32>);

impl Tracked {
    pub fn new(pgid: Option<u32>) -> Self {
        track(pgid);
        Self(pgid)
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        untrack(self.0);
    }
}

/// One report from Eviq: `+PGID` started, `-PGID` ended. Groups 0 and 1 are never listed, so a
/// bad line cannot make the reaper signal every process.
#[cfg(unix)]
fn apply(groups: &mut BTreeSet<i32>, line: &str) {
    let (add, n) = match (line.strip_prefix('+'), line.strip_prefix('-')) {
        (Some(n), _) => (true, n),
        (_, Some(n)) => (false, n),
        _ => return,
    };
    let Ok(n) = n.trim().parse::<i32>() else { return };
    if n <= 1 {
        return;
    }
    if add {
        groups.insert(n);
    } else {
        groups.remove(&n);
    }
}

/// Entry point of `eviq __reaper`.
#[cfg(unix)]
pub fn run() -> ! {
    // SAFETY: plain libc calls on this process. A new session detaches from the terminal, so
    // closing it cannot stop the reaper before its work is done.
    unsafe {
        libc::setsid();
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
    }
    let mut groups: BTreeSet<i32> = BTreeSet::new();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        apply(&mut groups, &line);
    }
    for g in groups {
        // SAFETY: signals a process group Eviq created for one of its commands.
        unsafe {
            libc::kill(-g, libc::SIGKILL);
        }
    }
    std::process::exit(0)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn tracks_started_and_ended_groups() {
        let mut g = BTreeSet::new();
        for line in ["+100", "+200", "-100", "+1", "+0", "+-5", "junk", "+300 "] {
            apply(&mut g, line);
        }
        assert_eq!(g.into_iter().collect::<Vec<_>>(), [200, 300]);
    }
}
