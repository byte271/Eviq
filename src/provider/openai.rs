//! OpenAI-compatible Chat Completions (OpenAI, OpenRouter, Ollama, vLLM, LM Studio, ...).

use anyhow::Result;
use serde_json::{Value, json};

use super::{events, send, tool_input};
use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage};

pub struct OpenAi {
    pub http: reqwest::Client,
    pub base: String,
    pub key: Option<String>,
    pub model: String,
    pub effort: Option<String>,
}

fn closed_fence_end(text: &str) -> Option<usize> {
    let mut open = false;
    let mut content = false;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']).trim_end();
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

impl OpenAi {
    pub(super) async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let official = reqwest::Url::parse(&self.base).is_ok_and(|u| u.host_str() == Some("api.openai.com"));
        let mut builder = self.http.post(format!("{}/chat/completions", self.base.trim_end_matches('/'))).json(&body(
            &self.model,
            req,
            // Servers other than OpenAI's may reject the field, so a level chosen in the session
            // applies there only when the config already sends one.
            super::effort().filter(|_| official || self.effort.is_some()).map(super::Effort::openai).or(self.effort.as_deref()),
            official,
        ));
        if let Some(key) = &self.key {
            builder = builder.bearer_auth(key);
        }
        let resp = send(builder, cancel).await?;

        let mut text = String::new();
        let mut tools: Vec<(String, String, String)> = Vec::new();
        let mut usage = Usage::default();
        let mut stop = Stop::Other;
        let mut finished = false;
        let mut gate = super::Gate::new(&req.tools);
        events(resp, cancel, |ev| {
            if ev.data.trim() == "[DONE]" {
                finished = true;
                return Ok(false);
            }
            let v: Value = serde_json::from_str(&ev.data).unwrap_or(Value::Null);
            if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
                anyhow::bail!("{msg}");
            }
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                let cached = u.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0);
                usage.input = u["prompt_tokens"].as_u64().unwrap_or(0).saturating_sub(cached);
                usage.cache_read = cached;
                usage.output = u["completion_tokens"].as_u64().unwrap_or(0);
            }
            let Some(choice) = v["choices"].get(0) else { return Ok(true) };
            let d = &choice["delta"];
            if let Some(s) = d["reasoning_content"].as_str().or_else(|| d["reasoning"].as_str()).filter(|s| !s.is_empty()) {
                on(Delta::Thinking(s.to_string()));
            }
            if let Some(s) = d["content"].as_str().filter(|s| !s.is_empty()) {
                text.push_str(s);
                let shown = gate.push(s);
                if !shown.is_empty() {
                    on(Delta::Text(shown));
                }
                if req.stop_at_fence
                    && let Some(end) = closed_fence_end(&text)
                {
                    text.truncate(end);
                    finished = true;
                    stop = Stop::EndTurn;
                    return Ok(false);
                }
            }
            for call in d["tool_calls"].as_array().into_iter().flatten() {
                let i = call["index"].as_u64().unwrap_or(tools.len() as u64) as usize;
                if i >= tools.len() {
                    tools.resize(i + 1, Default::default());
                }
                let slot = &mut tools[i];
                if let Some(id) = call["id"].as_str() {
                    slot.0 = id.to_string();
                }
                if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                    slot.1.push_str(name);
                    on(Delta::ToolStart { id: slot.0.clone(), name: slot.1.clone() });
                }
                if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str) {
                    slot.2.push_str(args);
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                finished = true;
                stop = match reason {
                    "stop" => Stop::EndTurn,
                    "tool_calls" | "function_call" => Stop::ToolUse,
                    "length" => Stop::MaxTokens,
                    "content_filter" => Stop::Refusal,
                    _ => Stop::Other,
                };
            }
            Ok(true)
        })
        .await?;
        if !finished {
            anyhow::bail!(super::Transient("the response stream ended before it completed".into()));
        }
        let tail = gate.finish();
        if !tail.is_empty() {
            on(Delta::Text(tail));
        }

        if tools.is_empty() {
            let (calls, rest) = super::calls_in_text(&text, &req.tools);
            if !calls.is_empty() {
                text = rest;
                tools = calls.into_iter().map(|(name, args)| (String::new(), name, args.to_string())).collect();
            }
        }
        let mut blocks = Vec::new();
        if !text.is_empty() {
            blocks.push(Block::Text { text });
        }
        for (i, (id, name, args)) in tools.into_iter().enumerate() {
            let id = if id.is_empty() { format!("call_{i}") } else { id };
            blocks.push(Block::ToolUse { id, name, input: tool_input(&args) });
        }
        if stop == Stop::EndTurn && blocks.iter().any(|b| matches!(b, Block::ToolUse { .. })) {
            stop = Stop::ToolUse;
        }
        Ok(Completion { message: Message { role: Role::Assistant, blocks }, stop, usage })
    }
}

/// `official` is OpenAI's own endpoint, whose reasoning models take `max_completion_tokens` and
/// reject `max_tokens`; compatible servers expect `max_tokens`.
pub(crate) fn body(model: &str, req: &Request, effort: Option<&str>, official: bool) -> Value {
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    for m in &req.messages {
        match m.role {
            Role::Assistant => {
                let text = m.text();
                let calls: Vec<Value> = m
                    .tool_uses()
                    .map(|(id, name, input)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": input.to_string()}}))
                    .collect();
                let mut msg = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                messages.push(msg);
            }
            Role::User => {
                let mut texts = Vec::new();
                let mut images = Vec::new();
                for b in &m.blocks {
                    match b {
                        Block::ToolResult { id, content, .. } => {
                            messages.push(json!({"role": "tool", "tool_call_id": id, "content": content}))
                        }
                        Block::Text { text } if !text.is_empty() => texts.push(text.as_str()),
                        Block::Image { media_type, data } => {
                            images.push(json!({"type": "image_url", "image_url": {"url": format!("data:{media_type};base64,{data}")}}))
                        }
                        _ => {}
                    }
                }
                if !images.is_empty() {
                    let mut parts = vec![json!({"type": "text", "text": texts.join("\n\n")})];
                    parts.extend(images);
                    messages.push(json!({"role": "user", "content": parts}));
                } else if !texts.is_empty() {
                    messages.push(json!({"role": "user", "content": texts.join("\n\n")}));
                }
            }
        }
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.schema}}))
        .collect();
    let mut body = json!({
        "model": model,
        "messages": messages,
        "tools": tools,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    body[if official { "max_completion_tokens" } else { "max_tokens" }] = json!(req.max_tokens);
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if req.require_tool {
        body["tool_choice"] = json!("required");
    }
    if let Some(e) = effort {
        body["reasoning_effort"] = json!(e);
    }
    body
}
