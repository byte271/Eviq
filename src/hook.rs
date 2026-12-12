//! Hooks: your own commands at moments in a task, set in config.toml (a workspace cannot add any).
//!
//! ```toml
//! [[hooks]]
//! on = "before_tool"          # before_tool | after_edit | prompt | done
//! run = "./scripts/guard.sh"  # run with sh in the workspace
//! tools = ["shell"]           # before_tool only: which tools (default: all)
//! ```
//!
//! Each hook gets JSON on stdin and `EVIQ_*` variables, and may run for a minute. Exiting with 2
//! means no: `before_tool` blocks the call, `prompt` stops the message, `after_edit` sends its
//! complaint to the model, and `done` sends the task back to work. stderr says why. Other
//! failures are shown to you and change nothing.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::cancel::Cancel;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    BeforeTool,
    AfterEdit,
    Prompt,
    Done,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub on: When,
    pub run: String,
    #[serde(default)]
    pub tools: Vec<String>,
}

/// Exit code with which a hook says no.
pub const BLOCK: i32 = 2;

pub struct Ran {
    /// The exit code; -1 when the hook could not start, timed out or was interrupted.
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Ran {
    /// What the hook said, preferring stderr.
    pub fn said(&self) -> &str {
        if self.err.is_empty() { &self.out } else { &self.err }
    }
}

impl Hook {
    pub fn applies(&self, when: When, tool: Option<&str>) -> bool {
        self.on == when && (self.tools.is_empty() || tool.is_some_and(|t| self.tools.iter().any(|x| x == t)))
    }

    /// Runs the hook in `root` with `input` on stdin, for at most a minute.
    pub async fn run(&self, root: &Path, input: &str, env: &[(&str, &str)], cancel: &Cancel) -> Ran {
        use tokio::io::AsyncWriteExt;
        #[cfg(windows)]
        if crate::sandbox::get().enabled {
            return Ran { code: -1, out: String::new(), err: "no Windows sandbox backend; hook refused".into() };
        }
        let mut command = crate::child_env::async_command("sh");
        command
            .arg("-c")
            .arg(&self.run)
            .current_dir(root)
            .envs(env.iter().map(|(k, v)| (k, crate::tools::clip(v, 32 * 1024))))
            .env("EVIQ", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let spawned = crate::reaper::spawn_async(&mut command);
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => return Ran { code: -1, out: String::new(), err: format!("could not start: {e}") },
        };
        let _tracked = crate::reaper::Tracked::new(child.id());
        let (mut stdin, mut stdout, mut stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let input = input.to_string();
        let feed = async move {
            if let Some(s) = stdin.as_mut() {
                let _ = s.write_all(input.as_bytes()).await;
            }
        };
        let work = async {
            let (_, out, err, status) = tokio::join!(feed, drain(stdout.take()), drain(stderr.take()), child.wait());
            (out, err, status)
        };
        let stop = |child: &tokio::process::Child| {
            if let Some(id) = child.id() {
                // SAFETY: signals the process group this hook was started in.
                crate::reaper::kill(id as i32);
            }
        };
        let text = |b: &[u8]| crate::tools::clip(String::from_utf8_lossy(b).trim(), 8_000);
        let outcome = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(60), work) => r.ok(),
            () = cancel.fired() => None,
        };
        match outcome {
            Some((out, err, Ok(status))) => Ran { code: status.code().unwrap_or(-1), out: text(&out), err: text(&err) },
            Some((_, _, Err(e))) => Ran { code: -1, out: String::new(), err: e.to_string() },
            None => {
                stop(&child);
                let why = if cancel.is_fired() { "interrupted" } else { "took over 60 seconds" };
                Ran { code: -1, out: String::new(), err: why.into() }
            }
        }
    }
}

async fn drain<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    if let Some(mut p) = pipe {
        let _ = p.read_to_end(&mut buf).await;
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hooks_see_their_input_and_can_say_no() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = Cancel::default();
        let guard = Hook {
            on: When::BeforeTool,
            run: "grep -q 'rm -rf' && { echo 'no rm -rf here' >&2; exit 2; }; exit 0".into(),
            tools: vec!["shell".into()],
        };
        assert!(guard.applies(When::BeforeTool, Some("shell")) && !guard.applies(When::BeforeTool, Some("read")));
        assert!(!guard.applies(When::Done, Some("shell")));
        let blocked = guard.run(dir.path(), r#"{"command":"rm -rf /"}"#, &[], &cancel).await;
        assert_eq!((blocked.code, blocked.said()), (BLOCK, "no rm -rf here"));
        assert_eq!(guard.run(dir.path(), r#"{"command":"ls"}"#, &[], &cancel).await.code, 0);
        let env = Hook { on: When::Prompt, run: "echo \"$EVIQ_TOOL:$(cat)\"".into(), tools: vec![] };
        assert_eq!(env.run(dir.path(), "hi", &[("EVIQ_TOOL", "x")], &cancel).await.out, "x:hi");
        let slow = Hook { on: When::Done, run: "sleep 30".into(), tools: vec![] };
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stopper.fire();
        });
        let started = std::time::Instant::now();
        assert_eq!(slow.run(dir.path(), "", &[], &cancel).await.err, "interrupted");
        assert!(started.elapsed() < Duration::from_secs(5));
        let toml: toml::Table = "[[hooks]]\non = \"after_edit\"\nrun = \"cargo fmt\"\n".parse().unwrap();
        let hooks: Vec<Hook> = toml["hooks"].clone().try_into().unwrap();
        assert_eq!(hooks[0].on, When::AfterEdit);
    }
}
