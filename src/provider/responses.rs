//! OpenAI Responses API, for OpenAI API keys and for ChatGPT plan usage. Requests are stateless
//! (`store: false`): each one carries the whole conversation, including the model's encrypted
//! reasoning items, so reasoning models keep their train of thought across tool calls.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::{Transient, events, send, tool_input};
use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage, closed_fence_end};

/// Who pays for a request.
pub enum Auth {
    /// An OpenAI API key.
    Key(String),
    /// The ChatGPT plan the user signed in with (`eviq login`).
    ChatGpt,
}

pub struct Responses {
    pub http: reqwest::Client,
    pub base: String,
    pub model: String,
    pub effort: Option<String>,
    pub auth: Auth,
}

impl Responses {
    pub(super) async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let token = match &self.auth {
            Auth::Key(k) => k.clone(),
            Auth::ChatGpt => crate::chatgpt::access_token(&self.http).await?,
        };
        self.complete_as(&token, req, on, cancel).await
    }

    pub(super) async fn complete_as(
        &self,
        token: &str,
        req: &Request,
        on: &mut (dyn FnMut(Delta) + Send),
        cancel: &Cancel,
    ) -> Result<Completion> {
        let effort = if super::deepseek_v4(&self.model) {
            super::openai_effort_value(&self.model, super::effort(), self.effort.as_deref(), true)
        } else {
            super::effort()
                .map(|e| if self.model.rsplit('/').next().unwrap_or(&self.model).starts_with("muse-") { e.name() } else { e.openai() })
                .or(self.effort.as_deref())
                .map(|e| json!(e))
        };
        let builder = self.http.post(format!("{}/responses", self.base.trim_end_matches('/'))).bearer_auth(token).json(&body(
            &self.model,
            req,
            effort,
            matches!(self.auth, Auth::Key(_)),
        ));
        let resp = send(builder, cancel).await?;
        let mut text = String::new();
        let mut blocks = Vec::new();
        let mut usage = Usage::default();
        let mut stop = None;
        let mut fence_stopped = false;
        events(resp, cancel, |ev| {
            let v: Value = serde_json::from_str(&ev.data).unwrap_or(Value::Null);
            match v["type"].as_str().unwrap_or_default() {
                "response.output_text.delta" => {
                    let d = v["delta"].as_str().unwrap_or_default();
                    let before = text.len();
                    text.push_str(d);
                    if req.stop_at_fence
                        && let Some(end) = closed_fence_end(&text)
                    {
                        let keep = end.saturating_sub(before).min(d.len());
                        let shown = &d[..keep];
                        text.truncate(end);
                        if !shown.is_empty() {
                            on(Delta::Text(shown.into()));
                        }
                        fence_stopped = true;
                        stop = Some(Stop::EndTurn);
                        return Ok(false);
                    }
                    on(Delta::Text(d.into()));
                }
                "response.reasoning_summary_text.delta" => on(Delta::Thinking(v["delta"].as_str().unwrap_or_default().into())),
                "response.output_item.added" if v["item"]["type"] == "function_call" => on(Delta::ToolStart {
                    id: v["item"]["call_id"].as_str().unwrap_or_default().into(),
                    name: v["item"]["name"].as_str().unwrap_or_default().into(),
                }),
                "response.output_item.done" if v["item"]["type"] == "function_call" => {
                    let item = &v["item"];
                    blocks.push(Block::ToolUse {
                        id: item["call_id"].as_str().unwrap_or_default().into(),
                        name: item["name"].as_str().unwrap_or_default().into(),
                        input: tool_input(item["arguments"].as_str().unwrap_or_default()),
                    });
                }
                "response.output_item.done" if v["item"]["type"] == "reasoning" => {
                    let item = &v["item"];
                    if let Some(encrypted) = item["encrypted_content"].as_str().filter(|e| !e.is_empty()) {
                        let summary = item["summary"]
                            .as_array()
                            .map(|s| s.iter().filter_map(|p| p["text"].as_str().map(str::to_string)).collect())
                            .unwrap_or_default();
                        blocks.push(Block::Reasoning {
                            id: item["id"].as_str().unwrap_or_default().into(),
                            encrypted: encrypted.into(),
                            summary,
                        });
                    }
                }
                kind @ ("response.completed" | "response.incomplete") => {
                    let u = &v["response"]["usage"];
                    let cached = u.pointer("/input_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0);
                    usage.input = u["input_tokens"].as_u64().unwrap_or(0).saturating_sub(cached);
                    usage.cache_read = cached;
                    usage.output = u["output_tokens"].as_u64().unwrap_or(0);
                    usage.reasoning = u.pointer("/output_tokens_details/reasoning_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let calls = blocks.iter().any(|b| matches!(b, Block::ToolUse { .. }));
                    stop = Some(match kind {
                        "response.completed" if calls => Stop::ToolUse,
                        "response.completed" => Stop::EndTurn,
                        _ if v.pointer("/response/incomplete_details/reason") == Some(&json!("max_output_tokens")) => Stop::MaxTokens,
                        _ if v.pointer("/response/incomplete_details/reason") == Some(&json!("content_filter")) => Stop::Refusal,
                        _ => Stop::Other,
                    });
                    return Ok(false);
                }
                "response.failed" | "error" => {
                    let e = v.pointer("/response/error").unwrap_or(&v);
                    let code = e["code"].as_str().unwrap_or("error");
                    let msg = format!("{code}: {}", e["message"].as_str().unwrap_or("the response failed"));
                    if matches!(code, "server_error" | "rate_limit_exceeded" | "server_is_overloaded") {
                        bail!(Transient::new(msg));
                    }
                    bail!(msg);
                }
                _ => {}
            }
            Ok(true)
        })
        .await?;
        let Some(stop) = stop else { bail!(Transient::new("the response stream ended before it completed")) };
        if fence_stopped && usage.output == 0 {
            usage.output = crate::context::text_tokens(&text) as u64;
        }
        if !text.is_empty() {
            let at = blocks.iter().position(|b| !matches!(b, Block::Reasoning { .. })).unwrap_or(blocks.len());
            blocks.insert(at, Block::Text { text });
        }
        Ok(Completion { message: Message { role: Role::Assistant, blocks }, stop, usage })
    }
}

/// Reasoning models take `reasoning` options and return encrypted reasoning items.
fn reasons(model: &str) -> bool {
    let m = model.rsplit('/').next().unwrap_or(model);
    m.starts_with("gpt-5")
        || m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4")
        || m.starts_with("muse-")
        || m.contains("codex")
}

/// `limit` sends `max_output_tokens`, which the plan route does not take.
pub(crate) fn body(model: &str, req: &Request, effort: Option<Value>, limit: bool) -> Value {
    let mut input = Vec::new();
    for m in &req.messages {
        let mut content = Vec::new();
        for b in &m.blocks {
            match (m.role, b) {
                (Role::User, Block::Text { text }) => content.push(json!({"type": "input_text", "text": text})),
                (Role::User, Block::Image { media_type, data }) => {
                    content.push(json!({"type": "input_image", "image_url": format!("data:{media_type};base64,{data}")}))
                }
                (Role::User, Block::ToolResult { id, content, .. }) => {
                    input.push(json!({"type": "function_call_output", "call_id": id, "output": content}))
                }
                (Role::Assistant, Block::Text { text }) => content.push(json!({"type": "output_text", "text": text})),
                (Role::Assistant, Block::ToolUse { id, name, input: args }) => {
                    flush(&mut input, m.role, &mut content);
                    input.push(json!({"type": "function_call", "call_id": id, "name": name, "arguments": args.to_string()}))
                }
                (Role::Assistant, Block::Reasoning { id, encrypted, summary }) => {
                    flush(&mut input, m.role, &mut content);
                    let summary: Vec<Value> = summary.iter().map(|s| json!({"type": "summary_text", "text": s})).collect();
                    input.push(json!({"type": "reasoning", "id": id, "encrypted_content": encrypted, "summary": summary}));
                }
                _ => {}
            }
        }
        flush(&mut input, m.role, &mut content);
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "name": t.name, "description": t.description, "parameters": t.schema}))
        .collect();
    let mut body = json!({"model": model, "instructions": req.system, "input": input, "tools": tools, "store": false, "stream": true});
    if limit {
        body["max_output_tokens"] = json!(req.max_tokens);
    }
    if reasons(model) {
        body["include"] = json!(["reasoning.encrypted_content"]);
        body["reasoning"] = json!({"summary": "auto"});
    }
    if let Some(e) = effort {
        body["reasoning"]["effort"] = e;
    }
    body
}

/// Emits the pending content parts as one message, keeping text and calls in their order.
fn flush(input: &mut Vec<Value>, role: Role, content: &mut Vec<Value>) {
    if !content.is_empty() {
        let role = if role == Role::User { "user" } else { "assistant" };
        input.push(json!({"role": role, "content": std::mem::take(content)}));
    }
}
