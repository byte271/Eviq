//! Replays scripted assistant turns from a JSON file — deterministic, offline, for tests and demos.
//!
//! Format: `[[{"type":"text","text":"..."}, {"type":"tool_use","id":"1","name":"read","input":{...}}], ...]`
//! A turn holding only the text `!error MESSAGE` fails that request with MESSAGE.

use std::collections::VecDeque;
use std::sync::Mutex;

use anyhow::{Context, Result};

use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage};

pub struct Script {
    turns: Mutex<VecDeque<ScriptTurn>>,
    /// Source file when this script came from the CLI, so durable worker processes can replay it too.
    pub(crate) path: Option<std::path::PathBuf>,
    /// Every request received, so tests can inspect what the model would have seen.
    pub seen: Mutex<Vec<Request>>,
}

struct ScriptTurn {
    blocks: Vec<Block>,
    stop: Option<Stop>,
}

impl Script {
    pub fn new(turns: Vec<Vec<Block>>) -> Self {
        Self {
            turns: Mutex::new(turns.into_iter().map(|blocks| ScriptTurn { blocks, stop: None }).collect()),
            path: None,
            seen: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_stops(turns: Vec<(Vec<Block>, Stop)>) -> Self {
        Self {
            turns: Mutex::new(turns.into_iter().map(|(blocks, stop)| ScriptTurn { blocks, stop: Some(stop) }).collect()),
            path: None,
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
        self.seen.lock().unwrap().push(req.clone());
        let turn = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| ScriptTurn { blocks: vec![Block::Text { text: "(script finished)".into() }], stop: None });
        let blocks = turn.blocks;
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
        let stop = turn
            .stop
            .unwrap_or_else(|| if blocks.iter().any(|b| matches!(b, Block::ToolUse { .. })) { Stop::ToolUse } else { Stop::EndTurn });
        Ok(Completion { message: Message { role: Role::Assistant, blocks }, stop, usage: Usage::default() })
    }
}
