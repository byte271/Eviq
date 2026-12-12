//! Provider-neutral conversation model.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        signature: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        content: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
    /// Base64-encoded image attached to a prompt with `@path`.
    Image {
        media_type: String,
        data: String,
    },
    /// An OpenAI reasoning item, kept opaque and sent back so the model keeps its reasoning
    /// across tool calls.
    Reasoning {
        id: String,
        encrypted: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        summary: Vec<String>,
    },
    /// OpenAI-compatible encrypted reasoning metadata, replayed only to Chat Completions APIs.
    OpenAiReasoningDetails {
        details: Vec<Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self { role: Role::User, blocks: vec![Block::Text { text: text.into() }] }
    }

    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn tool_uses(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.blocks.iter().filter_map(|b| match b {
            Block::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
            _ => None,
        })
    }

    /// What the person typed: text blocks Eviq did not add (`<eviq-…>` views), without the
    /// `[Eviq]` notes appended to the prompt.
    pub fn words(&self) -> String {
        let typed: String = self
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } if !text.starts_with("<eviq-") && !text.starts_with("[Eviq] ") => Some(text.as_str()),
                _ => None,
            })
            .collect();
        typed.split(crate::tasks::DEPENDENCY_EVIDENCE_OPEN).next().unwrap_or("").split("\n\n[Eviq] ").next().unwrap_or("").to_string()
    }

    /// A user message that carries a human prompt rather than only tool results.
    pub fn is_prompt(&self) -> bool {
        self.role == Role::User
            && self.blocks.iter().any(|b| matches!(b, Block::Text { .. }))
            && !self.blocks.iter().any(|b| matches!(b, Block::ToolResult { .. }))
    }

    /// A prompt typed by the person, not an internal control or recovery message.
    pub fn is_human_prompt(&self) -> bool {
        self.is_prompt()
            && (!self.text().starts_with("[Eviq]") || self.text().starts_with("[Eviq] The user wrote instructions for you as comments"))
    }

    /// A prompt carrying directions typed by the person, including live follow-ups relayed by Eviq.
    pub fn is_user_direction(&self) -> bool {
        self.is_human_prompt() || (self.is_prompt() && self.text().starts_with("[Eviq] The user added while you worked"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Hidden reasoning tokens inside `output`, when the provider reports them.
    #[serde(default)]
    pub reasoning: u64,
}

impl Usage {
    pub fn add(&mut self, o: Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.reasoning += o.reasoning;
    }
}

/// A fully compiled request, ready for any provider.
#[derive(Debug, Clone)]
pub struct Request {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    pub thinking_budget: Option<u32>,
    pub temperature: Option<f32>,
    /// Require one tool call because the current evidence state means prose cannot finish the task.
    pub require_tool: bool,
    /// End the stream as soon as one complete fenced code block has arrived.
    pub stop_at_fence: bool,
    /// Ask local providers to stop server-side at Eviq's explicit completion sentinel.
    pub server_stop_sentinel: bool,
    /// Total model context window the runtime budgeted for this request, when known.
    pub context_window: Option<usize>,
    /// Provider-enforced JSON schema for internal structured generation, when supported.
    pub response_schema: Option<Value>,
}

/// Byte end of the first complete fenced code block, if one has closed.
pub fn closed_fence_end(text: &str) -> Option<usize> {
    let mut open = false;
    let mut content = false;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if !open && trimmed.starts_with("```") {
            open = true;
        } else if open && trimmed.starts_with("```") {
            return content.then_some(offset + line.len());
        } else if open && !trimmed.trim().is_empty() {
            content = true;
        }
        offset += line.len();
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    Text(String),
    Thinking(String),
    ToolStart {
        id: String,
        name: String,
    },
    /// Something the user should know about the request itself, e.g. a retried stream.
    Notice(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    EndTurn,
    ToolUse,
    MaxTokens,
    /// The model declined to continue; the text says why when the provider gives a reason.
    Refusal,
    Other,
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub message: Message,
    pub stop: Stop,
    pub usage: Usage,
}

#[cfg(test)]
mod words_tests {
    use super::*;

    #[test]
    fn words_leave_out_a_note_eviq_added_as_its_own_block() {
        let mut prompt = Message::user_text("Change the box.");
        prompt.blocks.push(Block::Text { text: "[Eviq] Task reminder (the user's words): Change the box.".into() });
        assert_eq!(prompt.words(), "Change the box.");
    }
}
