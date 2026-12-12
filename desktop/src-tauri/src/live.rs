use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, watch};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Agent,
    Paused,
    Manual,
    Stopped,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Control {
    Start,
    Frame,
    Pause,
    TakeOver,
    Resume,
    Stop,
    Click { x: u16, y: u16 },
    Key { key: String },
}

#[derive(Serialize)]
pub(super) struct View {
    mode: Mode,
    png: Option<String>,
}

struct Pipe {
    _process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Pipe {
    fn start(mut command: Command) -> Result<Self, String> {
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Could not start the isolated display.")?;
        let input = process.stdin.take().ok_or("Missing isolated display input.")?;
        let output = BufReader::new(process.stdout.take().ok_or("Missing isolated display output.")?);
        Ok(Self { _process: process, input, output })
    }

    async fn request(&mut self, request: Value) -> Result<Value, String> {
        let mut bytes = serde_json::to_vec(&request).map_err(|_| "Invalid isolated display request.")?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await.map_err(|_| "The isolated display stopped.")?;
        let mut line = String::new();
        (&mut self.output).take(8 * 1024 * 1024).read_line(&mut line).await.map_err(|_| "Could not read the isolated display.")?;
        if !line.ends_with('\n') {
            return Err("The isolated display stopped or returned too much data.".into());
        }
        serde_json::from_str(&line).map_err(|_| "Invalid isolated display response.".into())
    }
}

struct Seat {
    root: PathBuf,
    session: String,
    mode: watch::Sender<Mode>,
    pipe: Option<Arc<Mutex<Pipe>>>,
}

impl Seat {
    fn belongs_to(&self, root: &Path, session: &str) -> bool {
        self.root == root && self.session == session
    }

    fn stop(&mut self) {
        self.mode.send_replace(Mode::Stopped);
        self.pipe.take();
    }
}

#[derive(Default)]
pub(super) struct Live(Mutex<Option<Seat>>);

impl Live {
    pub(super) async fn scoped_to(&self, root: &Path, session: &str) -> bool {
        self.0.lock().await.as_ref().is_some_and(|seat| seat.belongs_to(root, session))
    }

    pub(super) async fn stop(&self, root: &Path, session: &str) {
        if let Some(seat) = self.0.lock().await.as_mut().filter(|seat| seat.belongs_to(root, session)) {
            seat.stop();
        }
    }

    async fn request(&self, root: &Path, session: &str, required: Option<Mode>, request: Value) -> Result<Value, String> {
        let (pipe, mut mode) = {
            let slot = self.0.lock().await;
            let seat = slot.as_ref().filter(|seat| seat.belongs_to(root, session)).ok_or("This session has no live display.")?;
            (seat.pipe.as_ref().ok_or("The live display is stopped.")?.clone(), seat.mode.subscribe())
        };
        let mode_for_request = mode.clone();
        let response = tokio::select! {
            biased;
            _ = mode.wait_for(|mode| *mode == Mode::Stopped) => return Err("The live display is stopped.".into()),
            response = tokio::time::timeout(Duration::from_secs(18), async {
                let mut pipe = pipe.lock().await;
                let current = *mode_for_request.borrow();
                if !permits(current, required) {
                    return Ok(json!({"error": "The current live display mode does not permit this action."}));
                }
                pipe.request(request).await
            }) => response.unwrap_or_else(|_| Err("The live display did not answer.".into())),
        };
        if response.is_err() {
            let mut slot = self.0.lock().await;
            if let Some(seat) = slot.as_mut()
                && seat.pipe.as_ref().is_some_and(|current| Arc::ptr_eq(current, &pipe))
            {
                seat.stop();
            }
        }
        response
    }

    pub(super) async fn agent(&self, root: &Path, session: &str, input: Value) -> Value {
        self.request(root, session, Some(Mode::Agent), json!({"kind":"agent", "input":input}))
            .await
            .unwrap_or_else(|error| json!({"error": error}))
    }

    pub(super) async fn control(&self, root: PathBuf, session: String, control: Control) -> Result<View, String> {
        if matches!(control, Control::Start) {
            let mut slot = self.0.lock().await;
            if let Some(seat) = slot.as_mut() {
                seat.stop();
            }
            let mut command = super::core_sidecar()?;
            command.arg("__desktop-live").current_dir(&root);
            let pipe = Pipe::start(command)?;
            let (mode, _) = watch::channel(Mode::Agent);
            *slot = Some(Seat { root: root.clone(), session: session.clone(), mode, pipe: Some(Arc::new(Mutex::new(pipe))) });
        }
        let change = match control {
            Control::Pause => Some(Mode::Paused),
            Control::TakeOver => Some(Mode::Manual),
            Control::Resume => Some(Mode::Agent),
            Control::Stop => Some(Mode::Stopped),
            _ => None,
        };
        if let Some(next) = change {
            let mut slot = self.0.lock().await;
            if let Some(seat) = slot.as_mut().filter(|seat| seat.belongs_to(&root, &session)) {
                if next == Mode::Stopped {
                    seat.stop();
                } else if seat.pipe.is_some() {
                    seat.mode.send_replace(next);
                }
            }
        }
        let mode = {
            let slot = self.0.lock().await;
            slot.as_ref().filter(|seat| seat.belongs_to(&root, &session)).map_or(Mode::Stopped, |seat| *seat.mode.borrow())
        };
        let (required, input) = match control {
            Control::Start | Control::Frame if mode != Mode::Stopped => (None, json!({"kind":"frame"})),
            Control::Click { x, y } => (Some(Mode::Manual), json!({"kind":"click", "x":x, "y":y})),
            Control::Key { key } if key.len() <= 16 => (Some(Mode::Manual), json!({"kind":"key", "key":key})),
            Control::Key { .. } => return Err("Invalid key.".into()),
            _ => return Ok(View { mode, png: None }),
        };
        let response = self.request(&root, &session, required, input).await?;
        if let Some(error) = response["error"].as_str() {
            return Err(error.into());
        }
        let slot = self.0.lock().await;
        let mode = slot.as_ref().filter(|seat| seat.belongs_to(&root, &session)).map_or(Mode::Stopped, |seat| *seat.mode.borrow());
        Ok(View { mode, png: (mode != Mode::Stopped).then(|| response["png"].as_str().map(str::to_owned)).flatten() })
    }
}

fn permits(current: Mode, required: Option<Mode>) -> bool {
    current != Mode::Stopped && required.is_none_or(|mode| mode == current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_and_takeover_reject_agent_actions_and_stop_rejects_frames() {
        assert!(permits(Mode::Agent, Some(Mode::Agent)));
        assert!(!permits(Mode::Agent, Some(Mode::Manual)));
        assert!(!permits(Mode::Paused, Some(Mode::Agent)));
        assert!(!permits(Mode::Manual, Some(Mode::Agent)));
        assert!(permits(Mode::Manual, Some(Mode::Manual)));
        assert!(permits(Mode::Paused, None));
        assert!(!permits(Mode::Stopped, None));
    }
}
