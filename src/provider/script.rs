//! Replays scripted assistant turns from a JSON file — deterministic, offline, for tests and demos.
//!
//! Format: `[[{"type":"text","text":"..."}, {"type":"tool_use","id":"1","name":"read","input":{...}}], ...]`
//! A turn holding only the text `!error MESSAGE` fails that request with MESSAGE.

use std::collections::VecDeque;
#[cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(test)]
use std::time::Duration;

use anyhow::{Context, Result};

use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage};

pub struct Script {
    turns: Mutex<VecDeque<ScriptTurn>>,
    /// Source file when this script came from the CLI, so durable worker processes can replay it too.
    pub(crate) path: Option<std::path::PathBuf>,
    pub(crate) effort_override: Option<super::Effort>,
    #[cfg(test)]
    pub(crate) concurrency: Option<Arc<ScriptConcurrency>>,
    /// Every request received, so tests can inspect what the model would have seen.
    pub seen: Mutex<Vec<Request>>,
}

#[cfg(test)]
pub(crate) struct ScriptConcurrency {
    pub(crate) in_flight: AtomicUsize,
    pub(crate) maximum: AtomicUsize,
    pub(crate) delay: Duration,
}

#[cfg(test)]
struct ConcurrentRequest(Arc<ScriptConcurrency>);

#[cfg(test)]
impl Drop for ConcurrentRequest {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ScriptTurn {
    blocks: Vec<Block>,
    stop: Option<Stop>,
    usage: Usage,
}

impl Script {
    pub fn new(turns: Vec<Vec<Block>>) -> Self {
        Self {
            turns: Mutex::new(turns.into_iter().map(|blocks| ScriptTurn { blocks, stop: None, usage: Usage::default() }).collect()),
            path: None,
            effort_override: None,
            #[cfg(test)]
            concurrency: None,
            seen: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_stops(turns: Vec<(Vec<Block>, Stop)>) -> Self {
        Self {
            turns: Mutex::new(turns.into_iter().map(|(blocks, stop)| ScriptTurn { blocks, stop: Some(stop), usage: Usage::default() }).collect()),
            path: None,
            effort_override: None,
            #[cfg(test)]
            concurrency: None,
            seen: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_usage(turns: Vec<(Vec<Block>, Usage)>) -> Self {
        Self {
            turns: Mutex::new(turns.into_iter().map(|(blocks, usage)| ScriptTurn { blocks, stop: None, usage }).collect()),
            path: None,
            effort_override: None,
            #[cfg(test)]
            concurrency: None,
            seen: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_usage_and_stops(turns: Vec<(Vec<Block>, Stop, Usage)>) -> Self {
        Self {
            turns: Mutex::new(
                turns.into_iter().map(|(blocks, stop, usage)| ScriptTurn { blocks, stop: Some(stop), usage }).collect(),
            ),
            path: None,
            effort_override: None,
            #[cfg(test)]
            concurrency: None,
            seen: Mutex::default(),
        }
    }

    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading script {}", path.display()))?;
        let turns = serde_json::from_str(&text).context("parsing script")?;
        let mut script = Self::new(turns);
        script.path = Some(path.to_path_buf());
        Ok(script)
    }

    pub(super) async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        #[cfg(test)]
        let _concurrent_request = self.concurrency.as_ref().map(|state| {
            let current = state.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            state.maximum.fetch_max(current, Ordering::SeqCst);
            ConcurrentRequest(Arc::clone(state))
        });
        #[cfg(test)]
        if let Some(state) = &self.concurrency {
            tokio::time::sleep(state.delay).await;
        }
        self.seen.lock().unwrap().push(req.clone());
        let turn = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| ScriptTurn { blocks: vec![Block::Text { text: "(script finished)".into() }], stop: None, usage: Usage::default() });
        let ScriptTurn { blocks, stop, usage } = turn;
        if let [Block::Text { text }] = blocks.as_slice()
            && let Some(error) = text.strip_prefix("!error ")
        {
            anyhow::bail!("{error}");
        }
        for b in &blocks {
            match b {
                Block::Text { text } => {
                    for chunk in text.split_inclusive(' ') {
                        if cancel.is_fired() {
                            anyhow::bail!("cancelled");
                        }
                        on(Delta::Text(chunk.to_string()));
                    }
                }
                Block::Thinking { text, .. } => {
                    for chunk in text.split_inclusive(' ') {
                        if cancel.is_fired() {
                            anyhow::bail!("cancelled");
                        }
                        on(Delta::Thinking(chunk.to_string()));
                    }
                }
                Block::ToolUse { id, name, .. } => on(Delta::ToolStart { id: id.clone(), name: name.clone() }),
                _ => {}
            }
        }
        let stop = stop.unwrap_or_else(|| if blocks.iter().any(|b| matches!(b, Block::ToolUse { .. })) { Stop::ToolUse } else { Stop::EndTurn });
        Ok(Completion { message: Message { role: Role::Assistant, blocks }, stop, usage })
    }
}
