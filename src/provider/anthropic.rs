//! Anthropic Messages API with prompt caching and extended thinking.

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use super::{Transient, events, send, tool_input};
use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage};

pub struct Anthropic {
    pub http: reqwest::Client,
    pub base: String,
    pub key: String,
    pub model: String,
}

enum Partial {
    Text(String),
    Thinking(String, String),
    Tool(String, String, String),
    Skip,
}

impl Anthropic {
    pub(super) async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let builder = self
            .http
            .post(format!("{}/v1/messages", self.base.trim_end_matches('/')))
            .header("x-api-key", &self.key)
            .header("anthropic-version", "2023-06-01")
            .json(&body(&self.model, req));
        let resp = send(builder, cancel).await?;

        let mut parts: Vec<Partial> = Vec::new();
        let mut usage = Usage::default();
        let mut stop = Stop::Other;
        events(resp, cancel, |ev| {
            let v: Value = serde_json::from_str(&ev.data).unwrap_or(Value::Null);
            match v["type"].as_str().unwrap_or(&ev.event) {
                "message_start" => {
                    let u = &v["message"]["usage"];
                    usage.input = u["input_tokens"].as_u64().unwrap_or(0);
                    usage.cache_read = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                    usage.cache_write = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                }
                "content_block_start" => {
                    let b = &v["content_block"];
                    let part = match b["type"].as_str() {
                        Some("text") => Partial::Text(String::new()),
                        Some("thinking") => Partial::Thinking(String::new(), String::new()),
                        Some("tool_use") => {
                            let (id, name) = (b["id"].as_str().unwrap_or("").to_string(), b["name"].as_str().unwrap_or("").to_string());
                            on(Delta::ToolStart { id: id.clone(), name: name.clone() });
                            Partial::Tool(id, name, String::new())
                        }
                        _ => Partial::Skip,
                    };
                    let i = v["index"].as_u64().unwrap_or(parts.len() as u64) as usize;
                    parts.resize_with(parts.len().max(i + 1), || Partial::Skip);
                    parts[i] = part;
                }
                "content_block_delta" => {
                    let i = v["index"].as_u64().unwrap_or(0) as usize;
                    let d = &v["delta"];
                    match (parts.get_mut(i), d["type"].as_str()) {
                        (Some(Partial::Text(t)), Some("text_delta")) => {
                            let s = d["text"].as_str().unwrap_or("");
                            t.push_str(s);
                            on(Delta::Text(s.to_string()));
                        }
                        (Some(Partial::Thinking(t, _)), Some("thinking_delta")) => {
                            let s = d["thinking"].as_str().unwrap_or("");
                            t.push_str(s);
                            on(Delta::Thinking(s.to_string()));
                        }
                        (Some(Partial::Thinking(_, sig)), Some("signature_delta")) => sig.push_str(d["signature"].as_str().unwrap_or("")),
                        (Some(Partial::Tool(_, _, json)), Some("input_json_delta")) => {
                            json.push_str(d["partial_json"].as_str().unwrap_or(""))
                        }
                        _ => {}
                    }
                }
                "message_delta" => {
                    stop = match v["delta"]["stop_reason"].as_str() {
                        Some("end_turn" | "stop_sequence") => Stop::EndTurn,
                        Some("tool_use") => Stop::ToolUse,
                        Some("max_tokens") => Stop::MaxTokens,
                        _ => Stop::Other,
                    };
                    usage.output = v["usage"]["output_tokens"].as_u64().unwrap_or(usage.output);
                }
                "message_stop" => return Ok(false),
                "error" => {
                    let kind = v["error"]["type"].as_str().unwrap_or("error");
                    let msg = format!("{kind}: {}", v["error"]["message"].as_str().unwrap_or(""));
                    return Err(if kind == "overloaded_error" || kind == "api_error" { anyhow!(Transient(msg)) } else { anyhow!(msg) });
                }
                _ => {}
            }
            Ok(true)
        })
        .await?;

        let blocks = parts
            .into_iter()
            .filter_map(|p| match p {
                Partial::Text(text) => Some(Block::Text { text }),
                Partial::Thinking(text, signature) => Some(Block::Thinking { text, signature }),
                Partial::Tool(id, name, json) => Some(Block::ToolUse { id, name, input: tool_input(&json) }),
                Partial::Skip => None,
            })
            .collect();
        Ok(Completion { message: Message { role: Role::Assistant, blocks }, stop, usage })
    }
}

pub(crate) fn body(model: &str, req: &Request) -> Value {
    let mut messages: Vec<Value> = req.messages.iter().map(message).collect();
    if let Some(last) = messages.last_mut() {
        if let Some(block) = last["content"].as_array_mut().and_then(|c| c.last_mut()) {
            block["cache_control"] = json!({"type": "ephemeral"});
        }
        if let (Some(live), true) = (&req.live, last["role"] == "user") {
            last["content"].as_array_mut().unwrap().push(json!({"type": "text", "text": live}));
        }
    }
    let tools: Vec<Value> =
        req.tools.iter().map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.schema})).collect();
    let mut body = json!({
        "model": model,
        "max_tokens": req.max_tokens,
        "system": [{"type": "text", "text": req.system, "cache_control": {"type": "ephemeral"}}],
        "messages": messages,
        "tools": tools,
        "stream": true,
    });
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(budget) = req.thinking_budget {
        body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
        body["max_tokens"] = json!(req.max_tokens.max(budget + 4096));
    }
    body
}

fn message(m: &Message) -> Value {
    let mut content: Vec<Value> = m
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text { text } if text.is_empty() => None,
            Block::Text { text } => Some(json!({"type": "text", "text": text})),
            Block::Thinking { signature, .. } if signature.is_empty() => None,
            Block::Thinking { text, signature } => Some(json!({"type": "thinking", "thinking": text, "signature": signature})),
            Block::ToolUse { id, name, input } => Some(json!({"type": "tool_use", "id": id, "name": name, "input": input})),
            Block::ToolResult { id, content, is_error } => {
                Some(json!({"type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error}))
            }
            Block::Image { media_type, data } => {
                Some(json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}}))
            }
        })
        .collect();
    if content.is_empty() {
        content.push(json!({"type": "text", "text": "(empty)"}));
    }
    json!({"role": if m.role == Role::User { "user" } else { "assistant" }, "content": content})
}
