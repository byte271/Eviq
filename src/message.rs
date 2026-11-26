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
}

/// Budget charged for one image: providers bill roughly 1.5k tokens for a typical screenshot.
pub const IMAGE_CHARS: usize = 6_000;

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
                Block::Text { text } if !text.starts_with("<eviq-") => Some(text.as_str()),
                _ => None,
            })
            .collect();
        typed.split("\n\n[Eviq] ").next().unwrap_or("").to_string()
    }

    /// A user message that carries a human prompt rather than only tool results.
    pub fn is_prompt(&self) -> bool {
        self.role == Role::User
            && self.blocks.iter().any(|b| matches!(b, Block::Text { .. }))
            && !self.blocks.iter().any(|b| matches!(b, Block::ToolResult { .. }))
    }

    pub fn chars(&self) -> usize {
        self.blocks
            .iter()
            .map(|b| match b {
                Block::Text { text } => text.len(),
                Block::Thinking { text, .. } => text.len(),
                Block::Reasoning { summary, .. } => summary.iter().map(String::len).sum(),
                Block::ToolUse { input, name, .. } => name.len() + input.to_string().len(),
                Block::ToolResult { content, .. } => content.len(),
                Block::Image { .. } => IMAGE_CHARS,
            })
            .sum()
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
}

impl Usage {
    pub fn add(&mut self, o: Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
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
