//! Plain terminal output for commands and non-interactive runs: colors, the usage line and the
//! headless host.

use std::io::{IsTerminal, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::agent::{Approval, Event, Host, list_changes};
use crate::message::Usage;

static COLOR: AtomicBool = AtomicBool::new(false);

pub fn init_color() {
    let on =
        std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() && std::env::var("TERM").map_or(true, |t| t != "dumb");
    COLOR.store(on, Ordering::Relaxed);
}

/// Wraps `s` in an SGR sequence when color is enabled.
pub fn paint(code: &str, s: &str) -> String {
    if COLOR.load(Ordering::Relaxed) { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
}

pub fn dim(s: &str) -> String {
    paint("2", s)
}

fn tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

pub fn usage_line(u: &Usage) -> String {
    let input = u.input + u.cache_read + u.cache_write;
    let mut s = format!("{} in · {} out", tokens(input), tokens(u.output));
    if u.reasoning > 0 {
        s.push_str(&format!(" · {} reasoning", tokens(u.reasoning)));
    }
    if input > 0 && u.cache_read > 0 {
        s.push_str(&format!(" · {}% cached", u.cache_read * 100 / input));
    }
    s
}

/// Non-interactive host: streams the answer to stdout and activity to stderr, or NDJSON events.
pub struct Headless {
    pub json: bool,
    pub auto: bool,
    pub usage: Usage,
    /// Text was printed without a trailing newline.
    pub open: bool,
}

impl Host for Headless {
    fn event(&mut self, e: Event) {
        if let Event::Usage { usage } = &e {
            self.usage.add(*usage);
        }
        if self.json {
            let mut out = std::io::stdout().lock();
            let _ = serde_json::to_writer(&mut out, &e);
            let _ = out.write_all(b"\n");
            let _ = out.flush();
            return;
        }
        match e {
            Event::Text { text } => {
                print!("{text}");
                let _ = std::io::stdout().flush();
                self.open = !text.ends_with('\n');
            }
            Event::Call { title, .. } => {
                if std::mem::take(&mut self.open) {
                    println!();
                }
                eprintln!("● {title}");
            }
            Event::Result { outcome, .. } => eprintln!("  ⎿ {}", outcome.summary),
            Event::Checkpoint { n, changes } => eprintln!("  ◆ checkpoint #{n} · {} changed", changes.len()),
            Event::Notice { text } => eprintln!("  {text}"),
            Event::External { changes } => eprint!("  changed outside Eviq:\n{}", list_changes(&changes, 12)),
            _ => {}
        }
    }

    fn approve(&mut self, _: &str, _: &str, _: &Value) -> Approval {
        if self.auto {
            Approval::Once
        } else {
            Approval::Deny("Eviq is running non-interactively and this needs approval; allow it in config `allow`, or rerun with --mode go (sandbox stays on) or --mode full".into())
        }
    }
}
