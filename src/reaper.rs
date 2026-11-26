//! The reaper: a small helper process that outlives Eviq just long enough to stop the commands
//! Eviq started. Eviq reports each command's process group over a pipe; when the pipe closes,
//! because Eviq exited, crashed or was killed with SIGKILL, the reaper kills the groups still
//! listed. Nothing is left running in the background after Eviq is gone.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Mutex;

static PIPE: Mutex<Option<ChildStdin>> = Mutex::new(None);
/// The same groups, kept here too, for pausing and resuming them.
static GROUPS: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

pub fn groups() -> BTreeSet<u32> {
    GROUPS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Sends `sig` to every command group Eviq is running.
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
    let Ok(exe) = std::env::current_exe() else { return };
    let child = Command::new(exe).arg("__reaper").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut c) = child {
        *PIPE.lock().unwrap_or_else(|e| e.into_inner()) = c.stdin.take();
    }
}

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

/// The command in group `pgid` has ended.
pub fn untrack(pgid: Option<u32>) {
    if let Some(p) = pgid {
        GROUPS.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
        send(&format!("-{p}"));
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

#[cfg(test)]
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
