//! OpenAI-compatible Chat Completions (OpenAI, OpenRouter, Ollama, vLLM, LM Studio, ...).

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use super::{events, send, tool_input};
use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage, closed_fence_end};

pub struct OpenAi {
    pub http: reqwest::Client,
    pub base: String,
    pub key: Option<String>,
    pub model: String,
    pub effort: Option<String>,
}

impl OpenAi {
    /// Ask Ollama to unload this model after a client-side deadline. Merely dropping the HTTP
    /// stream can leave llama.cpp generating on CPU in the background.
    pub(super) async fn stop_ollama_model(&self) {
        let root = self.base.trim_end_matches('/').trim_end_matches("/v1");
        let Ok(client) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(2)).build() else { return };
        let _ =
            client.post(format!("{root}/api/generate")).json(&json!({"model": self.model, "keep_alive": 0, "stream": false})).send().await;
    }

    pub(super) async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        if super::is_ollama_endpoint(&self.base) {
            return self.complete_ollama(req, on, cancel).await;
        }
        let official = reqwest::Url::parse(&self.base).is_ok_and(|u| u.host_str() == Some("api.openai.com"));
        let local = super::local_endpoint(&self.base);
        let mut builder = self.http.post(format!("{}/chat/completions", self.base.trim_end_matches('/'))).json(&body(
            &self.model,
            req,
            super::openai_effort_value(&self.model, super::effort(), self.effort.as_deref(), official),
            official,
            local,
        ));
        if let Some(key) = &self.key {
            builder = builder.bearer_auth(key);
        }
        let resp = send(builder, cancel).await?;

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tools: Vec<(String, String, String)> = Vec::new();
        let mut usage = Usage::default();
        let mut stop = Stop::Other;
        let mut finished = false;
        let mut fence_stopped = false;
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
                usage.reasoning = u.pointer("/completion_tokens_details/reasoning_tokens").and_then(Value::as_u64).unwrap_or(0);
            }
            let Some(choice) = v["choices"].get(0) else { return Ok(true) };
            let d = &choice["delta"];
            if let Some(s) = d["reasoning_content"].as_str().or_else(|| d["reasoning"].as_str()).filter(|s| !s.is_empty()) {
                reasoning.push_str(s);
                on(Delta::Thinking(s.to_string()));
            }
            if let Some(s) = d["content"].as_str().filter(|s| !s.is_empty()) {
                text.push_str(s);
                let shown = gate.push(s);
                if !shown.is_empty() {
                    on(Delta::Text(shown));
                }
                if req.stop_at_fence
                    && !super::is_ollama_endpoint(&self.base)
                    && let Some(end) = closed_fence_end(&text)
                {
                    text.truncate(end);
                    finished = true;
                    fence_stopped = true;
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
            anyhow::bail!(super::Transient::new("the response stream ended before it completed"));
        }
        let tail = gate.finish();
        if !tail.is_empty() {
            on(Delta::Text(tail));
        }

        if fence_stopped && usage.output == 0 {
            usage.output = crate::context::text_tokens(&text) as u64;
        }
        Ok(finish_completion(text, reasoning, tools, usage, stop, req))
    }

    /// Ollama's OpenAI-compatible route ignores `options`; its native chat route is the only
    /// per-request way to pin `num_ctx`, so local Ollama endpoints use that route instead.
    async fn complete_ollama(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let root = self.base.trim_end_matches('/').trim_end_matches("/v1");
        let effort = super::effort().or_else(|| self.effort.as_deref().and_then(super::Effort::parse));
        let think = effort.map(|e| match e {
            super::Effort::Xhigh | super::Effort::Max => "high",
            e => e.name(),
        });
        let reasoning_model = ["reasoning", "r1", "qwq", "gpt-oss", "deepseek"].iter().any(|m| self.model.to_ascii_lowercase().contains(m));
        let builder = self.http.post(format!("{root}/api/chat")).json(&ollama_body(&self.model, req, think.filter(|_| reasoning_model)));
        let resp = send(builder, cancel).await?;

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tools: Vec<(String, String, String)> = Vec::new();
        let mut usage = Usage::default();
        let mut stop = Stop::Other;
        let mut finished = false;
        let mut gate = super::Gate::new(&req.tools);
        ndjson_events(resp, cancel, |v| {
            if let Some(msg) = v["error"].as_str() {
                anyhow::bail!(super::Transient::new(msg.to_string()));
            }
            let message = &v["message"];
            if let Some(s) = message["thinking"].as_str().filter(|s| !s.is_empty()) {
                reasoning.push_str(s);
                on(Delta::Thinking(s.to_string()));
            }
            if let Some(s) = message["content"].as_str().filter(|s| !s.is_empty()) {
                text.push_str(s);
                let shown = gate.push(s);
                if !shown.is_empty() {
                    on(Delta::Text(shown));
                }
            }
            for call in message["tool_calls"].as_array().into_iter().flatten() {
                let name = call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default().to_string();
                let args = match call.pointer("/function/arguments") {
                    Some(Value::String(raw)) => raw.clone(),
                    Some(v) => v.to_string(),
                    None => String::new(),
                };
                let id = call["id"].as_str().unwrap_or_default().to_string();
                if !name.is_empty() {
                    on(Delta::ToolStart { id: id.clone(), name: name.clone() });
                    tools.push((id, name, args));
                }
            }
            if v["done"].as_bool() == Some(true) {
                finished = true;
                usage.input = v["prompt_eval_count"].as_u64().unwrap_or(usage.input);
                usage.output = v["eval_count"].as_u64().unwrap_or(usage.output);
                stop = match v["done_reason"].as_str() {
                    Some("stop") | None => Stop::EndTurn,
                    Some("length") => Stop::MaxTokens,
                    _ => Stop::Other,
                };
                return Ok(false);
            }
            Ok(true)
        })
        .await?;
        if !finished && req.response_schema.is_some() && serde_json::from_str::<Value>(text.trim()).is_ok() {
            // Some Ollama/llama.cpp versions end a grammar-constrained JSON stream after the
            // closing object without a terminal `done` record. The complete JSON value is the
            // completion; discarding and regenerating it wastes the full local inference cost.
            finished = true;
            stop = Stop::EndTurn;
            if usage.output == 0 {
                usage.output = crate::context::text_tokens(&text) as u64;
            }
        }
        if !finished {
            anyhow::bail!(super::Transient::new("the response stream ended before it completed"));
        }
        let tail = gate.finish();
        if !tail.is_empty() {
            on(Delta::Text(tail));
        }
        Ok(finish_completion(text, reasoning, tools, usage, stop, req))
    }
}

fn finish_completion(
    mut text: String,
    reasoning: String,
    mut tools: Vec<(String, String, String)>,
    usage: Usage,
    mut stop: Stop,
    req: &Request,
) -> Completion {
    if tools.is_empty() {
        let (calls, rest) = super::calls_in_text(&text, &req.tools);
        if !calls.is_empty() {
            text = rest;
            tools = calls.into_iter().map(|(name, args)| (String::new(), name, args.to_string())).collect();
        }
    }
    let mut blocks = Vec::new();
    if !reasoning.is_empty() {
        blocks.push(Block::Thinking { text: reasoning, signature: String::new() });
    }
    if !text.is_empty() {
        blocks.push(Block::Text { text });
    }
    for (i, (id, name, args)) in tools.into_iter().enumerate() {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = if id.is_empty() { format!("call_{}_{}", i, NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) } else { id };
        blocks.push(Block::ToolUse { id, name, input: tool_input(&args) });
    }
    if stop == Stop::EndTurn && blocks.iter().any(|b| matches!(b, Block::ToolUse { .. })) {
        stop = Stop::ToolUse;
    }
    Completion { message: Message { role: Role::Assistant, blocks }, stop, usage }
}

async fn ndjson_events(resp: reqwest::Response, cancel: &Cancel, mut f: impl FnMut(Value) -> Result<bool>) -> Result<()> {
    let idle = if super::patient_endpoint(resp.url().as_str()) { std::time::Duration::from_secs(300) } else { super::STREAM_IDLE };
    let mut stream = resp.bytes_stream();
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let Some(chunk) = super::next_stream_chunk_within(&mut stream, cancel, idle).await? else { break };
        pending.extend_from_slice(&chunk);
        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=pos).collect();
            let line = String::from_utf8(line).map_err(|_| anyhow!("invalid UTF-8 in Ollama stream"))?;
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(line).map_err(|e| anyhow!("invalid Ollama stream item: {e}"))?;
            if !f(v)? {
                return Ok(());
            }
        }
    }
    if !pending.iter().all(|b| b.is_ascii_whitespace()) {
        let line = String::from_utf8(pending).map_err(|_| anyhow!("invalid UTF-8 in Ollama stream"))?;
        let v: Value = serde_json::from_str(line.trim()).map_err(|e| anyhow!("invalid Ollama stream item: {e}"))?;
        let _ = f(v)?;
    }
    Ok(())
}

pub(crate) fn ollama_body(model: &str, req: &Request, think: Option<&str>) -> Value {
    let mut body = body(model, req, None, false, true);
    let obj = body.as_object_mut().expect("chat body object");
    let max_tokens = obj.remove("max_tokens").and_then(|v| v.as_u64()).unwrap_or(req.max_tokens as u64);
    let temperature = obj.remove("temperature");
    obj.remove("stream_options");
    obj.remove("tool_choice");
    obj.remove("reasoning_effort");
    if let Some(format) = obj.remove("response_format").and_then(|v| v.pointer("/json_schema/schema").cloned()) {
        obj.insert("format".into(), format);
    }

    let mut options = json!({"num_predict": max_tokens});
    if req.server_stop_sentinel && req.tools.is_empty() {
        // Internal oracle repairs end their closing fence with an explicit sentinel. Server-side
        // stop avoids hidden generation without confusing opening and closing fences.
        options["stop"] = json!(["EVIQ_DONE"]);
    }
    if let Some(context) = req.context_window {
        options["num_ctx"] = json!(context);
    }
    if let Some(t) = temperature.and_then(|v| v.as_f64()) {
        options["temperature"] = json!(t);
    }
    obj.insert("options".into(), options);
    // Silent truncation would make Eviq's deterministic context accounting meaningless. Surface
    // overflow as an error so the normal fold-and-retry path handles it explicitly.
    obj.insert("truncate".into(), json!(false));
    obj.insert("shift".into(), json!(false));
    if let Some(think) = think {
        obj.insert("think".into(), json!(think));
    }

    if let Some(messages) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        let mut tool_names = std::collections::HashMap::new();
        for msg in messages.iter() {
            if msg["role"] != "assistant" {
                continue;
            }
            for call in msg["tool_calls"].as_array().into_iter().flatten() {
                if let (Some(id), Some(name)) = (call["id"].as_str(), call.pointer("/function/name").and_then(Value::as_str)) {
                    tool_names.insert(id.to_string(), name.to_string());
                }
            }
        }
        for msg in messages {
            if msg["role"] == "assistant" {
                if let Some(calls) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    for call in calls {
                        if let Some(raw) = call.pointer("/function/arguments").and_then(Value::as_str).map(str::to_string) {
                            call["function"]["arguments"] = serde_json::from_str(&raw).unwrap_or_else(|_| json!({"_invalid_json": raw}));
                        }
                        if let Some(index) = call["index"].as_u64().or(Some(0)) {
                            call["function"]["index"] = json!(index);
                        }
                        call.as_object_mut().unwrap().remove("type");
                    }
                }
            } else if msg["role"] == "tool" {
                if let Some(name) = msg["tool_call_id"].as_str().and_then(|id| tool_names.get(id)) {
                    msg["tool_name"] = json!(name);
                }
            } else if msg["role"] == "user"
                && let Some(parts) = msg.get("content").and_then(Value::as_array).cloned()
            {
                let mut texts = Vec::new();
                let mut images = Vec::new();
                for part in parts {
                    match part["type"].as_str() {
                        Some("text") => texts.push(part["text"].as_str().unwrap_or_default().to_string()),
                        Some("image_url") => {
                            let url = part.pointer("/image_url/url").and_then(Value::as_str).unwrap_or_default();
                            if let Some((_, data)) = url.split_once(";base64,") {
                                images.push(json!(data));
                            }
                        }
                        _ => {}
                    }
                }
                msg["content"] = json!(texts.join("\n\n"));
                if !images.is_empty() {
                    msg["images"] = json!(images);
                }
            }
        }
    }
    body
}

/// `official` is OpenAI's own endpoint, whose reasoning models take `max_completion_tokens` and
/// reject `max_tokens`; compatible servers expect `max_tokens`.
pub(crate) fn body(model: &str, req: &Request, effort: Option<Value>, official: bool, local: bool) -> Value {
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
                if super::kimi_k3(model) {
                    let reasoning: String = m
                        .blocks
                        .iter()
                        .filter_map(|b| match b {
                            Block::Thinking { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    if !reasoning.is_empty() {
                        // Kimi K3 requires assistant reasoning_content to be replayed with tool
                        // calls; dropping it makes later turns re-reason or lose call continuity.
                        msg["reasoning_content"] = json!(reasoning);
                    }
                }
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
    if local && let Some(context) = req.context_window {
        body["options"] = json!({"num_ctx": context});
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if req.require_tool {
        body["tool_choice"] = json!("required");
    }
    if let Some(e) = effort {
        body["reasoning_effort"] = e;
    }
    if let Some(schema) = &req.response_schema {
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": {"name": "eviq_structured_output", "strict": true, "schema": schema}
        });
    }
    body
}
