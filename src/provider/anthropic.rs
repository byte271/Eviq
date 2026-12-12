//! Anthropic Messages API: prompt caching, adaptive thinking and effort on current models, budgeted
//! thinking on older ones.

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use super::{Transient, events, send, tool_input};
use crate::cancel::Cancel;
use crate::message::{Block, Completion, Delta, Message, Request, Role, Stop, Usage, closed_fence_end};

pub struct Anthropic {
    pub http: reqwest::Client,
    pub base: String,
    pub key: String,
    pub model: String,
    /// `low` … `max`; current models only. `None` uses Eviq's default, `high`.
    pub effort: Option<String>,
}

/// What a model ID says about the request shape it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Generation {
    /// Claude 4.6 and later: adaptive thinking and `effort`; `budget_tokens` and sampling
    /// parameters are rejected or deprecated.
    pub adaptive: bool,
    /// Has a server-side refusal fallback (`fallbacks: "default"`).
    pub fallback: bool,
}

impl Generation {
    pub fn of(model: &str) -> Self {
        static ID: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"claude-(opus|sonnet|haiku|fable|mythos)-(\d+)(?:-(\d{1,2}))?(?:\D|$)").unwrap()
        });
        let Some(c) = ID.captures(model) else { return Self { adaptive: false, fallback: false } };
        let family = &c[1];
        let major: u32 = c[2].parse().unwrap_or(0);
        let minor: u32 = c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let adaptive = matches!(family, "fable" | "mythos") || major >= 5 || (major == 4 && minor >= 6 && family != "haiku");
        let fallback = match family {
            "opus" => major >= 5,
            "fable" | "mythos" => major > 5 || minor >= 1,
            "sonnet" => major > 5 || (major == 5 && minor >= 5),
            _ => false,
        };
        Self { adaptive, fallback }
    }
}

enum Partial {
    Text(String),
    Thinking(String, String),
    Tool(String, String, String),
    Skip,
}

impl Anthropic {
    /// Anthropic's own endpoint, where beta features are known to exist. Other servers that speak
    /// this protocol get only the plain request.
    fn official(&self) -> bool {
        reqwest::Url::parse(&self.base).is_ok_and(|u| u.host_str() == Some("api.anthropic.com"))
    }

    pub(super) async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let generation = Generation::of(&self.model);
        let official = self.official();
        let mut builder = self
            .http
            .post(format!("{}/v1/messages", self.base.trim_end_matches('/')))
            .header("x-api-key", &self.key)
            .header("anthropic-version", "2023-06-01")
            .json(&body(&self.model, req, super::effort().map(super::Effort::name).or(self.effort.as_deref()), official));
        let betas = betas(generation, official);
        if !betas.is_empty() {
            builder = builder.header("anthropic-beta", betas.join(","));
        }
        let resp = send(builder, cancel).await?;

        let mut parts: Vec<Partial> = Vec::new();
        let mut usage = Usage::default();
        let mut stop = Stop::Other;
        let mut finished = false;
        let mut fence_stopped = false;
        let mut output_text = String::new();
        let mut refusal = String::new();
        events(resp, cancel, |ev| {
            let v: Value = serde_json::from_str(&ev.data).unwrap_or(Value::Null);
            match v["type"].as_str().unwrap_or(&ev.event) {
                "message_start" => {
                    let u = &v["message"]["usage"];
                    usage.input = u["input_tokens"].as_u64().unwrap_or(0);
                    usage.cache_read = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                    usage.cache_write = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                    let dropped = v["message"]["input_transformations"].as_array().map_or(0, |a| {
                        a.iter().filter(|t| t["type"] == "thinking_dropped" && t["reason"] == "prefix_binding_mismatch").count()
                    });
                    if dropped > 0 {
                        on(Delta::Notice(format!("The API dropped {dropped} earlier reasoning block(s) because the history changed.")));
                    }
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
                            let before = output_text.len();
                            output_text.push_str(s);
                            if req.stop_at_fence
                                && let Some(end) = closed_fence_end(&output_text)
                            {
                                let keep = end.saturating_sub(before).min(s.len());
                                let shown = &s[..keep];
                                t.push_str(shown);
                                output_text.truncate(end);
                                if !shown.is_empty() {
                                    on(Delta::Text(shown.to_string()));
                                }
                                finished = true;
                                fence_stopped = true;
                                stop = Stop::EndTurn;
                                return Ok(false);
                            }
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
                        Some("end_turn" | "stop_sequence" | "pause_turn") => Stop::EndTurn,
                        Some("tool_use") => Stop::ToolUse,
                        Some("max_tokens" | "model_context_window_exceeded") => Stop::MaxTokens,
                        Some("refusal") => {
                            let d = &v["delta"]["stop_details"];
                            refusal =
                                [d["category"].as_str(), d["explanation"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(": ");
                            Stop::Refusal
                        }
                        _ => Stop::Other,
                    };
                    usage.output = v["usage"]["output_tokens"].as_u64().unwrap_or(usage.output);
                }
                "message_stop" => {
                    finished = true;
                    return Ok(false);
                }
                "error" => {
                    let kind = v["error"]["type"].as_str().unwrap_or("error");
                    let msg = format!("{kind}: {}", v["error"]["message"].as_str().unwrap_or(""));
                    return Err(if kind == "overloaded_error" || kind == "api_error" {
                        anyhow!(Transient::new(msg))
                    } else {
                        anyhow!(msg)
                    });
                }
                _ => {}
            }
            Ok(true)
        })
        .await?;
        if !finished {
            return Err(anyhow!(Transient::new("the response stream ended before the message was complete")));
        }
        if fence_stopped && usage.output == 0 {
            usage.output = crate::context::text_tokens(&output_text) as u64;
        }

        let mut blocks: Vec<Block> = parts
            .into_iter()
            .filter_map(|p| match p {
                Partial::Text(text) => Some(Block::Text { text }),
                Partial::Thinking(text, signature) => Some(Block::Thinking { text, signature }),
                Partial::Tool(id, name, json) => Some(Block::ToolUse { id, name, input: tool_input(&json) }),
                Partial::Skip => None,
            })
            .collect();
        if stop == Stop::Refusal && !refusal.is_empty() {
            blocks.retain(|b| !matches!(b, Block::Text { .. }));
            blocks.push(Block::Text { text: refusal });
        }
        Ok(Completion { message: Message { role: Role::Assistant, blocks }, stop, usage })
    }
}

/// Beta features used on Anthropic's own endpoint: server-side refusal fallback, and dropping a
/// reasoning block whose history changed instead of failing the request.
fn betas(generation: Generation, official: bool) -> Vec<&'static str> {
    let mut v = Vec::new();
    if official && generation.adaptive {
        v.push("thinking-binding-controls-2026-08-01");
    }
    if official && generation.fallback {
        v.push("server-side-fallback-2026-07-01");
    }
    v
}

pub(crate) fn body(model: &str, req: &Request, effort: Option<&str>, official: bool) -> Value {
    let generation = Generation::of(model);
    let mut messages: Vec<Value> = req.messages.iter().map(message).collect();
    if let Some(block) = messages.last_mut().and_then(|last| last["content"].as_array_mut()).and_then(|c| c.last_mut()) {
        block["cache_control"] = json!({"type": "ephemeral"});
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
    if generation.adaptive {
        let mut thinking = json!({"type": "adaptive", "display": "summarized"});
        if official {
            thinking["block_binding"] = json!({"prefix_mismatch_behavior": "drop_block"});
        }
        body["thinking"] = thinking;
        body["output_config"] = json!({"effort": effort.unwrap_or("high")});
        if official && generation.fallback {
            body["fallbacks"] = json!("default");
        }
    } else {
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if let Some(budget) = super::effort().map(super::Effort::budget).or(req.thinking_budget) {
            body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
            body["max_tokens"] = json!(req.max_tokens.max(budget + 4096));
        }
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
            Block::Reasoning { .. } => None,
            Block::OpenAiReasoningDetails { .. } => None,
        })
        .collect();
    if content.is_empty() {
        content.push(json!({"type": "text", "text": "(empty)"}));
    }
    json!({"role": if m.role == Role::User { "user" } else { "assistant" }, "content": content})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_map_to_request_shapes() {
        let g = Generation::of;
        for id in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "anthropic.claude-opus-5-5",
        ] {
            assert!(g(id).adaptive, "{id}");
        }
        for id in ["claude-sonnet-4-5", "claude-haiku-4-5", "claude-opus-4-5-20251101", "claude-3-7-sonnet-latest", "qwen3-coder"] {
            assert!(!g(id).adaptive, "{id}");
        }
        assert!(g("claude-opus-5-5").fallback && g("claude-sonnet-5-5").fallback && g("claude-fable-5-2").fallback);
        assert!(!g("claude-haiku-5-5").fallback && !g("claude-sonnet-5").fallback && !g("claude-opus-4-8").fallback);
    }

    #[test]
    fn current_models_get_adaptive_thinking_and_no_sampling() {
        let req = Request {
            system: "s".into(),
            messages: vec![Message::user_text("hi")],
            tools: vec![],
            max_tokens: 32_000,
            thinking_budget: Some(8_000),
            temperature: Some(0.2),
            require_tool: false,
            stop_at_fence: false,
            server_stop_sentinel: false,
            context_window: None,
            response_schema: None,
        };
        let b = body("claude-opus-5-5", &req, None, true);
        assert_eq!(b["thinking"]["type"], "adaptive");
        assert_eq!(b["thinking"]["block_binding"]["prefix_mismatch_behavior"], "drop_block");
        assert_eq!(b["output_config"]["effort"], "high");
        assert_eq!(b["fallbacks"], "default");
        assert!(b.get("temperature").is_none() && b["thinking"].get("budget_tokens").is_none());
        let other = body("claude-opus-5-5", &req, Some("max"), false);
        assert!(other.get("fallbacks").is_none() && other["thinking"].get("block_binding").is_none(), "only on Anthropic's endpoint");
        assert_eq!(other["output_config"]["effort"], "max");
        let old = body("claude-sonnet-4-5", &req, None, true);
        assert_eq!(old["thinking"]["budget_tokens"], 8_000);
        assert_eq!(old["temperature"], json!(0.2f32));
        assert!(old.get("output_config").is_none());
    }
}
