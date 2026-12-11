//! Device pressure: whether this machine is struggling, and pausing Eviq while it does.
//!
//! On Linux the kernel reports how much of the last ten seconds tasks spent stalled on memory, CPU
//! and disk (pressure stall information); available memory backs it up. On macOS the kernel's
//! memory pressure level and the load average stand in. Pausing freezes the commands Eviq started
//! (SIGSTOP) and holds the agent before its next step; resuming continues both.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cancel::Cancel;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// Percent of time all tasks were stalled on memory (Linux), or the macOS pressure level × 25.
    pub memory_stall: f32,
    /// One-minute load average per core, in percent: 300 means three runnable tasks per core.
    pub load: f32,
    /// Percent of time all tasks were stalled on disk.
    pub io_stall: f32,
    /// Available memory in MiB, and in total.
    pub available: u64,
    pub total: u64,
}

fn psi(kind: &str, line: &str) -> Option<f32> {
    let text = std::fs::read_to_string(format!("/proc/pressure/{kind}")).ok()?;
    let row = text.lines().find(|l| l.starts_with(line))?;
    row.split_whitespace().find_map(|f| f.strip_prefix("avg10="))?.parse().ok()
}

fn meminfo() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |k: &str| text.lines().find(|l| l.starts_with(k))?.split_whitespace().nth(1)?.parse::<u64>().ok();
    Some((field("MemAvailable:")? / 1024, field("MemTotal:")? / 1024))
}

#[cfg(unix)]
fn load_per_core() -> f32 {
    let mut avg = [0f64; 3];
    // SAFETY: getloadavg writes at most three doubles into the array it is given.
    let n = unsafe { libc::getloadavg(avg.as_mut_ptr(), 3) };
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    if n < 1 { 0.0 } else { (avg[0] / cores * 100.0) as f32 }
}

#[cfg(windows)]
fn load_per_core() -> f32 {
    0.0
}

pub fn read() -> Reading {
    // Debug builds can simulate a struggling device to exercise the interface.
    #[cfg(debug_assertions)]
    if std::env::var_os("EVIQ_SIMULATE_STRAIN").is_some() {
        return Reading { memory_stall: 30.0, load: 100.0, io_stall: 0.0, available: 310, total: 16_086 };
    }
    let (available, total) = meminfo().unwrap_or((0, 0));
    let mut r = Reading { available, total, ..Reading::default() };
    match psi("memory", "full") {
        Some(m) => {
            r.memory_stall = m;
            r.load = load_per_core();
            r.io_stall = psi("io", "full").unwrap_or(0.0);
        }
        None => {
            r.load = load_per_core();
            #[cfg(target_os = "macos")]
            {
                // 1 normal, 2 warning, 4 critical.
                let level = std::process::Command::new("sysctl")
                    .args(["-n", "kern.memorystatus_vm_pressure_level"])
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f32>().ok())
                    .unwrap_or(1.0);
                r.memory_stall = (level - 1.0).max(0.0) * 25.0;
            }
        }
    }
    r
}

/// Why the device counts as struggling, or `None` when it is fine.
pub fn judge(r: &Reading) -> Option<String> {
    if r.memory_stall >= 10.0 || (r.total > 0 && r.available * 100 < r.total * 4) {
        return Some(if r.total > 0 {
            format!("memory is nearly full ({} MB free of {} MB)", r.available, r.total)
        } else {
            "memory is nearly full".into()
        });
    }
    if r.io_stall >= 40.0 {
        return Some(format!("the disk is saturated ({:.0}% of the time stalled)", r.io_stall));
    }
    // A build that keeps every core busy is normal; three runnable tasks per core is not.
    if r.load >= 300.0 {
        return Some(format!("the processor is overloaded ({:.1} tasks waiting per core)", r.load / 100.0));
    }
    None
}

/// The command Eviq started that uses the most memory, as (command, MiB), on Linux.
pub fn heaviest() -> Option<(String, u64)> {
    let groups = crate::reaper::groups();
    if groups.is_empty() {
        return None;
    }
    let page = 4096u64;
    let mut by_group: Vec<(u32, u64)> = Vec::new();
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let Some((_, rest)) = stat.rsplit_once(')') else { continue };
        let f: Vec<&str> = rest.split_whitespace().collect();
        let (Some(pgrp), Some(rss)) = (f.get(2).and_then(|x| x.parse::<u32>().ok()), f.get(21).and_then(|x| x.parse::<u64>().ok())) else {
            continue;
        };
        if groups.contains(&pgrp) {
            match by_group.iter_mut().find(|(g, _)| *g == pgrp) {
                Some((_, m)) => *m += rss * page,
                None => by_group.push((pgrp, rss * page)),
            }
        }
    }
    let (g, bytes) = by_group.into_iter().max_by_key(|x| x.1)?;
    let cmd = std::fs::read(format!("/proc/{g}/cmdline")).ok()?;
    let cmd: Vec<String> = cmd.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    // Commands run as `bash -c CMD` or through the sandbox; show the command itself.
    let shown = cmd.last().cloned().unwrap_or_default();
    Some((shown.lines().next().unwrap_or("").chars().take(60).collect(), bytes >> 20))
}

static PAUSED: AtomicBool = AtomicBool::new(false);
static RESUMED: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

pub fn paused() -> bool {
    PAUSED.load(Ordering::SeqCst)
}

/// Freezes the commands Eviq started and holds the agent before its next step.
pub fn pause() {
    PAUSED.store(true, Ordering::SeqCst);
    #[cfg(unix)]
    crate::reaper::signal(libc::SIGSTOP);
}

pub fn resume() {
    PAUSED.store(false, Ordering::SeqCst);
    #[cfg(unix)]
    crate::reaper::signal(libc::SIGCONT);
    RESUMED.notify_waiters();
}

/// Waits while Eviq is paused; an interruption ends the wait.
pub async fn hold(cancel: &Cancel) {
    while paused() && !cancel.is_fired() {
        let woken = RESUMED.notified();
        if !paused() {
            break;
        }
        tokio::select! {
            () = woken => {}
            () = cancel.fired() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judges_memory_cpu_and_disk() {
        let fine = Reading { memory_stall: 1.0, load: 120.0, io_stall: 2.0, available: 8000, total: 16000 };
        assert_eq!(judge(&fine), None);
        let low = Reading { available: 300, ..fine.clone() };
        assert!(judge(&low).unwrap().starts_with("memory is nearly full (300 MB free"));
        assert!(judge(&Reading { memory_stall: 25.0, ..fine.clone() }).is_some());
        assert!(judge(&Reading { load: 450.0, ..fine.clone() }).unwrap().contains("processor"));
        assert!(judge(&Reading { io_stall: 60.0, ..fine }).unwrap().contains("disk"));
        let r = read();
        assert!(r.load >= 0.0);
    }

    #[tokio::test]
    async fn hold_waits_for_resume_or_interrupt() {
        pause();
        let cancel = Cancel::default();
        let waiter = tokio::spawn({
            let c = cancel.clone();
            async move { hold(&c).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiter.is_finished());
        resume();
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter).await.unwrap().unwrap();
        pause();
        cancel.fire();
        tokio::time::timeout(std::time::Duration::from_secs(2), hold(&cancel)).await.unwrap();
        resume();
    }
}
