//! Wire-level tests against a local mock HTTP server speaking SSE.

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::message::{Block, Message, Role, Stop};

/// Serves one canned response per connection, in order; returns the base URL and the request bodies.
async fn serve(responses: Vec<(u16, String)>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for (status, body) in responses {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            let body_start = loop {
                let n = sock.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..body_start]).to_lowercase();
            assert!(!head.lines().any(|line| line.starts_with("user-agent:")));
            let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
            while buf.len() < body_start + len {
                let n = sock.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            bodies.push(serde_json::from_slice(&buf[body_start..body_start + len]).unwrap());
            let kind = if status == 200 { "text/event-stream" } else { "application/json" };
            let resp =
                format!("HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len());
            // Dribble the body to exercise chunk boundaries.
            for piece in resp.as_bytes().chunks(7) {
                let _ = sock.write_all(piece).await;
            }
        }
        bodies
    });
    (base, task)
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap_or("message"))).collect()
}

fn request() -> Request {
    Request {
        system: "sys".into(),
        messages: vec![Message::user_text("hi")],
        tools: vec![crate::tools::spec("read", "Read a file.", json!({"type": "object"}))],
        max_tokens: 100,
        thinking_budget: None,
        temperature: None,
        require_tool: false,
        stop_at_fence: false,
        server_stop_sentinel: false,
        context_window: None,
        response_schema: None,
    }
}

async fn run(p: Provider) -> (Completion, String) {
    let mut text = String::new();
    let done = p
        .complete(
            &request(),
            &mut |d| {
                if let Delta::Text(t) = d {
                    text.push_str(&t)
                }
            },
            &Cancel::default(),
        )
        .await
        .unwrap();
    (done, text)
}

#[tokio::test]
async fn concurrent_model_requests_are_limited_to_64_and_all_finish() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    let mut script = Script::new((0..70).map(|_| vec![Block::Text { text: "ok".into() }]).collect());
    script.concurrency = Some(Arc::new(super::script::ScriptConcurrency {
        in_flight: AtomicUsize::new(0),
        maximum: AtomicUsize::new(0),
        delay: Duration::from_millis(40),
    }));
    let provider = Arc::new(Provider::Script(script));
    let req = request();
    let requests = (0..70).map(|_| {
        let provider = Arc::clone(&provider);
        let req = req.clone();
        tokio::spawn(async move {
            let mut on = |_| {};
            provider.complete(&req, &mut on, &Cancel::default()).await.unwrap();
        })
    });
    for request in requests {
        request.await.unwrap();
    }
    let Provider::Script(script) = provider.as_ref() else { unreachable!() };
    let maximum = script.concurrency.as_ref().unwrap().maximum.load(Ordering::SeqCst);
    assert!(maximum <= 64, "observed {maximum} concurrent requests");
    assert_eq!(script.seen.lock().unwrap().len(), 70);
}

#[test]
fn transient_retry_backoff_is_capped_but_persistent() {
    assert_eq!(retry_wait(1), std::time::Duration::from_secs(1));
    assert_eq!(retry_wait(2), std::time::Duration::from_secs(2));
    assert_eq!(retry_wait(4), std::time::Duration::from_secs(8));
    assert_eq!(retry_wait(9), std::time::Duration::from_secs(8));
    let total: std::time::Duration = (1..ATTEMPTS).map(retry_wait).sum();
    assert_eq!(total, std::time::Duration::from_secs(55));
}

#[tokio::test]
async fn silent_stream_is_a_transient_stall() {
    let mut stream = futures_util::stream::pending::<Result<bytes::Bytes, reqwest::Error>>();
    let err = next_stream_chunk_within(&mut stream, &Cancel::default(), std::time::Duration::from_millis(5)).await.unwrap_err();
    assert!(err.downcast_ref::<Transient>().is_some());
}

fn keepalive_chunks(count: usize, send_event: bool) -> impl futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> {
    futures_util::stream::unfold(0usize, move |index| async move {
        if index < count {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            Some((Ok(bytes::Bytes::from_static(b": keep-alive\n\n")), index + 1))
        } else if index == count && send_event {
            Some((Ok(bytes::Bytes::from_static(b"data: ready\n\n")), index + 1))
        } else {
            None
        }
    })
}

#[tokio::test]
async fn keepalive_sse_stream_can_wait_past_byte_idle_for_an_event() {
    let mut received = 0;
    events_from_stream(
        Box::pin(keepalive_chunks(6, true)),
        &Cancel::default(),
        std::time::Duration::from_millis(100),
        std::time::Duration::from_millis(300),
        |_| {
            received += 1;
            Ok(true)
        },
    )
    .await
    .unwrap();
    assert_eq!(received, 1);
}

#[tokio::test]
async fn keepalive_only_sse_stream_eventually_times_out() {
    let idle = std::time::Duration::from_millis(100);
    let keepalive_idle = std::time::Duration::from_millis(300);
    let started = std::time::Instant::now();
    let err = events_from_stream(Box::pin(keepalive_chunks(20, false)), &Cancel::default(), idle, keepalive_idle, |_| Ok(true))
        .await
        .unwrap_err();
    assert!(err.downcast_ref::<Transient>().is_some());
    assert!(err.to_string().contains("the response stream produced no events"));
    assert!(started.elapsed() >= keepalive_idle);
}

#[test]
fn rate_limit_waiting_uses_server_and_congestion_hints() {
    let explicit = Transient::after("HTTP 429: slow down", Some(std::time::Duration::from_secs(42)));
    assert_eq!(transient_wait(&explicit, 1), std::time::Duration::from_secs(42));
    let plain_429 = Transient::new("HTTP 429: slow down");
    assert_eq!(transient_wait(&plain_429, 1), std::time::Duration::from_secs(20));
    let queued = Transient::new("HTTP 503: router policy queue max_wait_ms limit reached");
    assert_eq!(transient_wait(&queued, 1), std::time::Duration::from_secs(15));
    assert!(endpoint_congested(&queued));
    let overloaded = Transient::new("HTTP 503: Service temporarily overloaded");
    assert_eq!(transient_wait(&overloaded, 4), std::time::Duration::from_secs(15));
    assert!(endpoint_congested(&overloaded));
}

#[test]
fn deepseek_v4_effort_uses_its_native_scale() {
    let model = "deepseek/deepseek-v4.1-flash-1017-free";
    assert_eq!(openai_effort_value(model, None, None, false), Some(json!("low")));
    assert_eq!(openai_effort_value(model, Some(Effort::Medium), None, false), Some(json!("high")));
    assert_eq!(openai_effort_value(model, Some(Effort::Max), None, false), Some(json!("max")));
    assert_eq!(openai_effort_value(model, None, Some("medium"), false), Some(json!("high")));
    assert_eq!(openai_effort_value(model, None, Some("75"), false), Some(json!("75")));
}

#[test]
fn kimi_k3_effort_uses_nvidias_supported_scale() {
    let model = "moonshotai/kimi-k3.1-pro";
    assert_eq!(openai_effort_value(model, None, None, false), None);
    assert_eq!(openai_effort_value(model, Some(Effort::Medium), None, false), Some(json!("medium")));
    assert_eq!(openai_effort_value(model, Some(Effort::Xhigh), None, false), Some(json!("high")));
    assert_eq!(openai_effort_value(model, Some(Effort::Max), None, false), Some(json!("max")));
}

#[test]
fn kimi_k3_gets_an_agentic_output_budget_by_default() {
    let p = Provider::OpenAi(OpenAi {
        http: http(),
        base: "https://integrate.api.nvidia.com/v1".into(),
        key: None,
        model: "moonshotai/kimi-k3.1-pro".into(),
        effort: None,
    });
    assert_eq!(p.default_max_tokens(), 16_384);
}

#[test]
fn unknown_compatible_servers_do_not_get_unconfigured_session_effort() {
    assert_eq!(openai_effort_value("unknown-model", Some(Effort::Low), None, false), None);
    assert_eq!(openai_effort_value("unknown-model", Some(Effort::Low), None, true), Some(json!("low")));
    assert_eq!(openai_effort_value("unknown-model", None, Some("medium"), false), Some(json!("medium")));
}

#[test]
fn hosted_catalog_metadata_becomes_capability_facts() {
    let catalog = json!({"data": [{
        "id": "moonshotai/kimi-k3.1-pro",
        "owned_by": "moonshotai",
        "context_window": 1_048_576,
        "supports_tools": true,
        "supports_thinking": true
    }]});
    let capability = catalog_capability(&catalog, "moonshotai/kimi-k3.1-pro").unwrap();
    assert_eq!(capability.context, Some(1_048_576));
    assert_eq!(capability.native_tools, Some(true));
    assert_eq!(capability.thinking, Some(true));
    assert_eq!(capability.family.as_deref(), Some("moonshotai"));
}

#[test]
fn llama_metadata_distinguishes_slot_limit_and_training_context() {
    let catalog = json!({"data":[{"id":"local","meta":{"n_ctx":65536,"n_ctx_train":262144,"n_params":30_532_122_624_u64}}]});
    let facts = catalog_capability(&catalog, "local").unwrap();
    assert_eq!(facts.context, Some(65536));
    assert_eq!(facts.parameter_size.as_deref(), Some("30.53B"));
    let props = json!({"model_alias":"local","default_generation_settings":{"n_ctx":16384,"params":{"n_predict":-1}},
        "chat_template_caps":{"supports_tool_calls":true}});
    assert!(llama_capability(&props, "other").is_none());
    let facts = llama_capability(&props, "local").unwrap();
    assert_eq!(facts.context, Some(16384));
    assert_eq!(facts.native_tools, Some(true));
    assert_eq!(facts.max_output, None);
}

#[test]
fn ollama_metadata_respects_positive_configured_limits() {
    let facts = ollama_capability(&json!({
        "parameters": "num_ctx 8192\nnum_predict 2048\nstop other",
        "model_info": {"qwen3.context_length":262144},
        "capabilities":["completion","tools"]
    }))
    .unwrap();
    assert_eq!(facts.context, Some(8192));
    assert_eq!(facts.max_output, Some(2048));
    assert_eq!(facts.native_tools, Some(true));
}

#[test]
fn tool_input_repairs_only_unambiguous_trailing_commas() {
    assert_eq!(tool_input(r#"{"path":"literal,}", "args":[1,2,],}"#), json!({"path":"literal,}", "args":[1,2]}));
    for malformed in [r#"{"command":"echo broken}"#, r#"{"command":,}"#, r#"{"command":"echo x",,}"#] {
        assert_eq!(tool_input(malformed), json!({"_invalid_json":malformed}));
    }
}

#[tokio::test]
async fn local_probe_combines_authenticated_catalog_and_slot_metadata() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        routing::get,
    };
    let app = Router::new()
        .route("/v1/models", get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer local-test");
            Json(json!({"data":[{"id":"coder","max_completion_tokens":3072,"meta":{"n_ctx":65536,"n_params":30_532_122_624_u64}}]}))
        }))
        .route("/props", get(|| async {
            Json(json!({"model_alias":"coder","default_generation_settings":{"n_ctx":16384},"chat_template_caps":{"supports_tool_calls":true}}))
        }))
        .route("/api/version", get(|| async { StatusCode::NOT_FOUND }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Provider::OpenAi(OpenAi {
        http: reqwest::Client::new(),
        base,
        key: Some("local-test".into()),
        model: "coder".into(),
        effort: None,
    });
    let cap = provider.probe().await.unwrap();
    assert_eq!(cap.context, Some(16384));
    assert_eq!(cap.max_output, Some(3072));
    assert_eq!(cap.parameter_size.as_deref(), Some("30.53B"));
    assert_eq!(cap.native_tools, Some(true));
    server.abort();
}

#[tokio::test]
async fn anthropic_stream_with_tool_call_and_retry() {
    let stream = sse(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "cache_creation_input_tokens": 0}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Héllo "}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "world"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "tu1", "name": "read", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"path\": \"sr"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "c/main.rs\"}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 7}}),
        json!({"type": "message_stop"}),
    ]);
    let overloaded = json!({"error": {"message": "Overloaded"}}).to_string();
    let (base, server) = serve(vec![(529, overloaded), (200, stream)]).await;
    let p = Provider::Anthropic(Anthropic { http: http(), base, key: "k".into(), model: "m".into(), effort: None });
    let (done, text) = run(p).await;
    assert_eq!(text, "Héllo world");
    assert_eq!(done.stop, Stop::ToolUse);
    assert_eq!(done.usage.cache_read, 90);
    assert_eq!(done.usage.output, 7);
    assert_eq!(done.message.role, Role::Assistant);
    assert_eq!(done.message.blocks[1], Block::ToolUse { id: "tu1".into(), name: "read".into(), input: json!({"path": "src/main.rs"}) });
    let bodies = server.await.unwrap();
    assert_eq!(bodies.len(), 2, "the overloaded response was retried");
    let body = &bodies[1];
    assert_eq!(body["stream"], true);
    let last = body["messages"].as_array().unwrap().last().unwrap()["content"].as_array().unwrap().clone();
    assert_eq!(last.last().unwrap()["cache_control"]["type"], "ephemeral", "the whole history, views included, is cached");
}

#[test]
fn embedded_tls_fallback_client_builds() {
    let client = http_builder().use_preconfigured_tls(embedded_tls_config()).build();
    assert!(client.is_ok());
}

#[test]
fn private_network_and_nvidia_endpoints_are_patient_without_becoming_local() {
    assert!(patient_endpoint("http://172.17.0.1:8765/v1"));
    assert!(patient_endpoint("https://integrate.api.nvidia.com/v1"));
    assert!(!local_endpoint("http://172.17.0.1:8765/v1"));
    assert!(!patient_endpoint("https://api.openai.com/v1"));
}

#[tokio::test]
async fn openai_stream_with_fragmented_tool_calls() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": "Let me "}}]}),
        json!({"choices": [{"index": 0, "delta": {"content": "check."}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "read", "arguments": "{\"pa"}}]}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": "th\": \"a.txt\"}"}}]}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 5, "prompt_tokens_details": {"cached_tokens": 40}}}),
    ];
    let mut stream: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    stream.push_str("data: [DONE]\n\n");
    let (base, server) = serve(vec![(200, stream)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    let (done, text) = run(p).await;
    assert_eq!(text, "Let me check.");
    assert_eq!(done.stop, Stop::ToolUse);
    assert_eq!(done.message.tool_uses().next().unwrap(), ("c1", "read", &json!({"path": "a.txt"})));
    assert_eq!(done.usage.cache_read, 40);
    let body = &server.await.unwrap()[0];
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["tools"][0]["function"]["name"], "read");
}

#[tokio::test]
async fn kimi_reasoning_is_kept_and_replayed() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"reasoning_content": "inspect "}}]}),
        json!({"choices": [{"index": 0, "delta": {"reasoning_content": "first", "content": "ok"}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ];
    let mut stream: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    stream.push_str("data: [DONE]\n\n");
    let (base, server) = serve(vec![(200, stream)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "moonshotai/kimi-k3.1-pro".into(), effort: None });
    let (done, text) = run(p).await;
    server.await.unwrap();
    assert_eq!(text, "ok");
    assert_eq!(done.message.blocks[0], Block::Thinking { text: "inspect first".into(), signature: String::new() });

    let mut req = request();
    req.messages = vec![Message::user_text("hi"), done.message, Message::user_text("continue")];
    let kimi = super::openai::body("moonshotai/kimi-k3.1-pro", &req, None, false, false);
    assert_eq!(kimi["messages"][2]["reasoning_content"], "inspect first");
    let other = super::openai::body("other-model", &req, None, false, false);
    assert!(other["messages"][2].get("reasoning_content").is_none());
}

#[tokio::test]
async fn openai_reasoning_details_merge_by_index_and_replay_unchanged() {
    let stream = sse(&[
        json!({"choices":[{"delta":{"reasoning_details":[
            {"type":"reasoning.encrypted","data":"a","id":"","format":"","index":0},
            {"type":"reasoning.encrypted","data":"x","id":"r1","format":"enc","index":1}
        ]}}]}),
        json!({"choices":[{"delta":{"reasoning_details":[
            {"type":"replacement","data":"b","id":"r0","format":"enc","index":0},
            {"type":"replacement","data":"y","id":"","format":"","index":1}
        ]}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
    ]);
    let (base, server) = serve(vec![(200, stream)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "reasoning-details-test".into(), effort: None });
    let (done, _) = run(p).await;
    server.await.unwrap();
    let details = done.message.blocks.iter().find_map(|b| match b {
        Block::OpenAiReasoningDetails { details } => Some(details),
        _ => None,
    });
    let expected = json!([
        {"type":"reasoning.encrypted","data":"ab","id":"r0","format":"enc","index":0},
        {"type":"reasoning.encrypted","data":"xy","id":"r1","format":"enc","index":1}
    ]);
    assert_eq!(serde_json::to_value(details.unwrap()).unwrap(), expected);

    let mut replay = request();
    replay.messages.push(done.message);
    let body = super::openai::body("reasoning-details-test", &replay, None, false, false);
    assert_eq!(body["messages"][2]["reasoning_details"], expected);
}

#[test]
fn reasoning_details_are_not_synthesized_or_sent_to_other_interfaces() {
    let mut req = request();
    req.messages.push(Message { role: Role::Assistant, blocks: vec![Block::Text { text: "answer".into() }] });
    let body = super::openai::body("ordinary-model", &req, None, false, false);
    assert!(body["messages"][2].get("reasoning_details").is_none());

    req.messages[1] = Message {
        role: Role::Assistant,
        blocks: vec![Block::OpenAiReasoningDetails { details: vec![json!({"type": "reasoning.encrypted", "data": "secret", "index": 0})] }],
    };
    let anthropic = super::anthropic::body("claude-3-7-sonnet", &req, None, false);
    assert!(!anthropic.to_string().contains("reasoning_details"));
    let responses = super::responses::body("gpt-5", &req, None, false);
    assert_eq!(responses["input"].as_array().unwrap().len(), 1);
    assert!(!responses["input"].to_string().contains("secret"));
}

#[tokio::test]
async fn deepseek_flash_requests_default_to_low_effort() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"content": "ok"}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ];
    let mut stream: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    stream.push_str("data: [DONE]\n\n");
    let (base, server) = serve(vec![(200, stream)]).await;
    let p =
        Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "deepseek/deepseek-v4.1-flash-1017-free".into(), effort: None });
    let (done, text) = run(p).await;
    assert_eq!(text, "ok");
    assert_eq!(done.stop, Stop::EndTurn);
    let body = &server.await.unwrap()[0];
    assert_eq!(body["reasoning_effort"], "low");
}

#[tokio::test]
async fn incomplete_tool_stream_keeps_its_stop_reason() {
    let stream = |reason: Value| {
        sse(&[json!({"choices":[{"delta":{"tool_calls":[{
            "index":0,"function":{"name":"read","arguments":"{\"path\":"}
        }]},"finish_reason":reason}]})])
    };
    let (base, server) = serve(vec![(200, stream(json!("length")))]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    assert_eq!(run(p).await.0.stop, Stop::MaxTokens);
    server.await.unwrap();
    // No finish reason and no [DONE]: the stream was cut off. It is asked for again, then fails.
    let (base, server) = serve(vec![(200, stream(Value::Null)), (200, stream(Value::Null)), (200, stream(Value::Null))]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    let err = p.complete(&request(), &mut |_| {}, &Cancel::default()).await.unwrap_err();
    assert!(err.to_string().contains("ended before it completed"), "{err}");
    server.await.unwrap();
}

#[tokio::test]
async fn client_errors_are_not_retried() {
    let (base, server) = serve(vec![(401, json!({"error": {"message": "invalid x-api-key"}}).to_string())]).await;
    let p = Provider::Anthropic(Anthropic { http: http(), base, key: "bad".into(), model: "m".into(), effort: None });
    let err = p.complete(&request(), &mut |_| {}, &Cancel::default()).await.unwrap_err();
    assert_eq!(err.to_string(), "HTTP 401: invalid x-api-key");
    assert_eq!(server.await.unwrap().len(), 1);
}

#[test]
fn tool_calls_written_as_text_are_recovered() {
    let tools = vec![crate::tools::spec("read", "", serde_json::json!({}))];
    let text = "Reading it.\n<tool_call>\n{\"name\": \"read\", \"arguments\": {\"path\": \"a.py\"}}\n</tool_call>\n\
                ```json\n{\"name\": \"nope\", \"arguments\": {}}\n```";
    let (calls, rest) = super::calls_in_text(text, &tools);
    assert_eq!(calls, [("read".to_string(), serde_json::json!({"path": "a.py"}))]);
    assert!(rest.starts_with("Reading it.") && rest.contains("nope"), "{rest}");
}

#[test]
fn bare_json_tool_calls_are_recovered() {
    let tools = vec![crate::tools::spec("find", "", serde_json::json!({}))];
    let (calls, rest) = super::calls_in_text("{\"name\": \"find\", \"arguments\": {\"pattern\": \"calc.py\"}}", &tools);
    assert_eq!(calls, [("find".to_string(), serde_json::json!({"pattern": "calc.py"}))]);
    assert!(rest.is_empty());
}

#[test]
fn multiline_whole_reply_tool_calls_are_recovered() {
    let tools = vec![crate::tools::spec("write", "", serde_json::json!({}))];
    let text = r#"{"arguments": {
  "path": "hello.txt",
  "content": "hello world"
},
 "name": "write"}"#;
    let (calls, rest) = super::calls_in_text(text, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"path":"hello.txt","content":"hello world"}))]);
    assert!(rest.is_empty());
    let (calls, _) = super::calls_in_text(r#"{"input":{"path":"a.txt"},"name":"write"}"#, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"path":"a.txt"}))]);
    let malformed = r#"{"arguments": {"content": "hello world", "path": "hello.txt"}, "name: "write"}"#;
    let (calls, _) = super::calls_in_text(malformed, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"content":"hello world","path":"hello.txt"}))]);
    let with_prose = r#"Before.
{"name":"write","arguments":"{\"path\":\"a.txt\"}"}"#;
    let (calls, _) = super::calls_in_text(with_prose, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"path":"a.txt"}))]);
    let trailing = r#"{"arguments": {
  "content": "hello world",
  "path": "hello.txt"
}, "name: "write"}
Done."#;
    let (calls, rest) = super::calls_in_text(trailing, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"content":"hello world","path":"hello.txt"}))]);
    assert_eq!(rest, "Done.");
    let quoted_brace = r#"{"arguments": {"content": "}", "path": "hello.txt"}, "name: "write"}"#;
    let (calls, _) = super::calls_in_text(quoted_brace, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"content":"}","path":"hello.txt"}))]);
    let indented = "  {\"name\":\"write\",\"arguments\":{\"path\":\"a.txt\"}}";
    let (calls, _) = super::calls_in_text(indented, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"path":"a.txt"}))]);
    let array_example = "Example:\n```json\n[\n{\n\"name\":\"write\",\"arguments\":{\"path\":\"a.txt\"}}\n}\n]\n```";
    let (calls, _) = super::calls_in_text(array_example, &tools);
    assert!(calls.is_empty(), "objects inside JSON array examples are not calls");
    let after_comma_prose = "First, inspect it.\n{\"name\":\"write\",\"arguments\":{\"path\":\"a.txt\"}}";
    let (calls, _) = super::calls_in_text(after_comma_prose, &tools);
    assert_eq!(calls, [("write".to_string(), serde_json::json!({"path":"a.txt"}))]);
}

#[test]
fn bare_json_arguments_without_a_tool_name_are_not_calls() {
    let tools = vec![crate::tools::spec(
        "write",
        "",
        serde_json::json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}),
    )];
    let (calls, rest) = super::calls_in_text(
        r#"Here is the call.
{"content":"hello world","path":"hello.txt"}"#,
        &tools,
    );
    assert!(calls.is_empty(), "schema-shaped JSON examples must not trigger workspace writes");
    assert!(rest.contains("hello world"));
}

#[test]
fn gate_hides_text_tool_calls_and_streams_the_rest() {
    let tools = vec![crate::tools::spec("read", "", serde_json::json!({}))];
    let run = |chunks: &[&str]| {
        let mut g = super::Gate::new(&tools);
        let mut out: String = chunks.iter().map(|c| g.push(c)).collect();
        out.push_str(&g.finish());
        out
    };
    assert_eq!(run(&["Reading.\n{\"name\": \"re", "ad\", \"arguments\": {}}\n", "Done."]), "Reading.\nDone.");
    assert_eq!(run(&["See `x` and\n<b>bold</b>\n```python\nprint(1)\n```\n"]), "See `x` and\n<b>bold</b>\n```python\nprint(1)\n```\n");
    assert_eq!(run(&["ok\n```json\n{\"a\": 1}\n```"]), "ok\n```json\n{\"a\": 1}\n```", "JSON that is not a call is shown");
    assert_eq!(run(&["Fix:\n```python\n{\"name\": \"read\", \"arguments\": {}}\n```\n"]), "Fix:\n", "a call under any fence tag");
    assert_eq!(run(&["<tool_call>{\"name\": \"read\", \"arguments\": {\"path\": \"a\"}}</tool_call>"]), "");
    assert_eq!(
        run(&["{\"arguments\": {\n", "  \"path\": \"a\"\n", "}, \"name\": \"read\"}"]),
        "",
        "a bare multiline call is held until complete and hidden"
    );
    assert_eq!(
        run(&[r#"{"name": "read", "arguments": {"path": "}\n"}}"#, ".more"]),
        ".more",
        "a brace inside a quoted argument does not end the object"
    );
    assert_eq!(
        run(&["{\"arguments\": {\"path\": \"a\"}, \"name: \"read\"}\n", "Done."]),
        "Done.",
        "a malformed multiline call is hidden without buffering trailing prose"
    );
}

#[test]
fn text_calls_with_nested_arguments_are_recovered() {
    let tools = vec![crate::tools::spec("edit", "", serde_json::json!({}))];
    let text = "Fixing.\n```json\n{\"name\": \"edit\", \"arguments\": {\"path\": \"a\", \"edits\": [{\"replace\": \"1:abc\", \"with\": \"x\"}]}}\n```\nDone.";
    let (calls, rest) = super::calls_in_text(text, &tools);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1["edits"][0]["with"], "x");
    assert!(!rest.contains("edits"), "{rest}");
}

#[test]
fn images_serialize_for_both_wire_formats() {
    let mut req = request();
    req.messages[0].blocks.push(Block::Image { media_type: "image/png".into(), data: "AAAA".into() });
    let a = anthropic::body("m", &req, None, false);
    assert_eq!(a["messages"][0]["content"][1]["source"]["data"], "AAAA");
    let o = openai::body("m", &req, None, false, false);
    let parts = &o["messages"][1]["content"];
    assert_eq!(parts[0]["text"], "hi");
    assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AAAA");
}

#[tokio::test]
async fn wrong_protocol_switches_once_and_sticks() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"content": "hi"}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ];
    let stream: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect::<String>() + "data: [DONE]\n\n";
    let missing = json!({"error": {"message": "Not Found"}}).to_string();
    let (base, server) = serve(vec![(404, missing), (200, stream.clone()), (200, stream)]).await;
    let p = Provider::Anthropic(Anthropic { http: http(), base: base.clone(), key: "k".into(), model: "m".into(), effort: None });
    assert_eq!(run(p).await.1, "hi");
    let p = Provider::Anthropic(Anthropic { http: http(), base, key: "k".into(), model: "m".into(), effort: None });
    assert!(p.label().starts_with("openai/"));
    assert_eq!(run(p).await.1, "hi", "later requests go straight to the working protocol");
    let bodies = server.await.unwrap();
    assert!(bodies[0].get("system").is_some() && bodies[1].get("system").is_none());
}

#[tokio::test]
async fn refused_endpoint_fails_fast() {
    let p = Provider::OpenAi(OpenAi { http: http(), base: "http://127.0.0.1:9/v1".into(), key: None, model: "m".into(), effort: None });
    let start = std::time::Instant::now();
    let err = p.complete(&request(), &mut |_| {}, &Cancel::default()).await.unwrap_err();
    assert!(err.to_string().contains("cannot connect to the model endpoint"), "{err}");
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "refused endpoint must not be retried: {:?}", start.elapsed());
}

#[tokio::test]
async fn chatgpt_responses_stream_with_tool_call() {
    let stream = sse(&[
        json!({"type": "response.output_text.delta", "delta": "Reading."}),
        json!({"type": "response.output_item.added", "item": {"type": "function_call", "call_id": "c1", "name": "read"}}),
        json!({"type": "response.output_item.done", "item": {"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{\"path\":\"a\"}"}}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 10, "output_tokens": 3, "input_tokens_details": {"cached_tokens": 4}, "output_tokens_details": {"reasoning_tokens": 2}}}}),
    ]);
    let (base, server) = serve(vec![(200, stream)]).await;
    let p = Responses { http: http(), base, model: "m".into(), effort: None, auth: Auth::ChatGpt };
    let mut req = request();
    req.messages.push(Message {
        role: Role::Assistant,
        blocks: vec![
            Block::Text { text: "ok".into() },
            Block::ToolUse { id: "c0".into(), name: "read".into(), input: json!({"path": "b"}) },
        ],
    });
    req.messages
        .push(Message { role: Role::User, blocks: vec![Block::ToolResult { id: "c0".into(), content: "B".into(), is_error: false }] });
    let done = p.complete_as("t", &req, &mut |_| {}, &Cancel::default()).await.unwrap();
    assert_eq!(done.stop, Stop::ToolUse);
    assert_eq!((done.usage.input, done.usage.cache_read, done.usage.output, done.usage.reasoning), (6, 4, 3, 2));
    assert_eq!(done.message.blocks[0], Block::Text { text: "Reading.".into() });
    assert_eq!(done.message.blocks[1], Block::ToolUse { id: "c1".into(), name: "read".into(), input: json!({"path": "a"}) });
    let body = &server.await.unwrap()[0];
    assert_eq!((body["store"].clone(), body["stream"].clone(), body["instructions"].clone()), (json!(false), json!(true), json!("sys")));
    let kinds: Vec<String> =
        body["input"].as_array().unwrap().iter().map(|i| i.get("type").unwrap_or(&i["role"]).as_str().unwrap().to_string()).collect();
    assert_eq!(kinds, ["user", "assistant", "function_call", "function_call_output"]);
    assert_eq!(body["tools"][0]["name"], "read");
}

#[tokio::test]
async fn reasoning_items_are_kept_and_sent_back() {
    let stream = sse(&[
        json!({"type": "response.output_item.done", "item": {"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC", "summary": [{"type": "summary_text", "text": "plan"}]}}),
        json!({"type": "response.output_item.done", "item": {"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{}"}}),
        json!({"type": "response.completed", "response": {"usage": {}}}),
    ]);
    let (base, server) = serve(vec![(200, stream)]).await;
    let p = Responses { http: http(), base, model: "gpt-5".into(), effort: Some("high".into()), auth: Auth::Key("k".into()) };
    let done = p.complete_as("k", &request(), &mut |_| {}, &Cancel::default()).await.unwrap();
    assert_eq!(done.message.blocks[0], Block::Reasoning { id: "rs_1".into(), encrypted: "ENC".into(), summary: vec!["plan".into()] });
    let body = &server.await.unwrap()[0];
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(body["reasoning"]["effort"], "high");
    assert!(body.get("max_output_tokens").is_some(), "API keys send a response budget");
    let mut req = request();
    req.messages.push(done.message);
    let replay = super::responses::body("gpt-5", &req, None, true);
    let items = replay["input"].as_array().unwrap();
    assert!(items.iter().any(|i| i["type"] == "reasoning" && i["encrypted_content"] == "ENC" && i["summary"][0]["text"] == "plan"));
}

#[test]
fn muse_responses_replay_encrypted_reasoning() {
    let body = super::responses::body("muse-ember-1.1", &request(), Some(json!("max")), true);
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(body["reasoning"]["effort"], "max");
}

#[tokio::test]
async fn a_stream_cut_off_after_output_is_asked_again() {
    let partial = sse(&[json!({"choices": [{"index": 0, "delta": {"content": "par"}}]})]);
    let full = sse(&[
        json!({"choices": [{"index": 0, "delta": {"content": "full"}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ]);
    let (base, _server) = serve(vec![(200, partial), (200, full)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    let mut notices = Vec::new();
    let done = p
        .complete(
            &request(),
            &mut |d| {
                if let Delta::Notice(n) = d {
                    notices.push(n)
                }
            },
            &Cancel::default(),
        )
        .await
        .unwrap();
    assert_eq!(done.message.text(), "full", "only the completed attempt is kept");
    assert_eq!(notices.len(), 1);
}

#[tokio::test]
async fn chatgpt_failed_response_is_an_error() {
    let stream = sse(&[
        json!({"type": "response.failed", "response": {"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}}}),
    ]);
    let (base, _server) = serve(vec![(200, stream)]).await;
    let p = Responses { http: http(), base, model: "m".into(), effort: None, auth: Auth::ChatGpt };
    let err = p.complete_as("t", &request(), &mut |_| {}, &Cancel::default()).await.unwrap_err();
    assert!(err.to_string().starts_with("subscription_sharing_usage_limit_exceeded"), "{err}");
}

#[tokio::test]
async fn openai_fence_contract_ends_stream_without_waiting_for_trailing_text() {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"content": "```python\n"}}]}),
        json!({"choices": [{"index": 0, "delta": {"content": "def value():\n    return 1\n"}}]}),
        json!({"choices": [{"index": 0, "delta": {"content": "```\nEXTRA TEXT THAT SHOULD NOT STREAM"}}]}),
    ];
    let mut stream: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    stream.push_str("data: [DONE]\n\n");
    let (base, _server) = serve(vec![(200, stream)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    let mut req = request();
    req.tools.clear();
    req.stop_at_fence = true;
    let done = p.complete(&req, &mut |_| {}, &Cancel::default()).await.unwrap();
    assert_eq!(done.stop, Stop::EndTurn);
    assert_eq!(done.message.text(), "```python\ndef value():\n    return 1\n```\n");
    assert!(!done.message.text().contains("EXTRA"));
}

#[tokio::test]
async fn openai_retries_rejected_output_limit_and_remembers_working_limit() {
    let complete = sse(&[json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})]);
    let (base, server) =
        serve(vec![(400, r#"{"error":{"message":"max_tokens must be <= 8192"}}"#.into()), (200, complete.clone()), (200, complete)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "limit-test".into(), effort: None });
    let mut req = request();
    req.max_tokens = 16_384;
    p.complete(&req, &mut |_| {}, &Cancel::default()).await.unwrap();
    p.complete(&req, &mut |_| {}, &Cancel::default()).await.unwrap();

    let bodies = server.await.unwrap();
    assert_eq!(bodies[0]["max_tokens"], 16_384);
    assert_eq!(bodies[1]["max_tokens"], 8_192);
    assert_eq!(bodies[2]["max_tokens"], 8_192);
}

#[tokio::test]
async fn openai_uses_half_budget_when_rejection_has_no_numeric_limit() {
    let complete = sse(&[json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})]);
    let (base, server) =
        serve(vec![(400, r#"{"error":{"message":"MAX_COMPLETION_TOKENS is not supported at this size"}}"#.into()), (200, complete)]).await;
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "fallback-limit-test".into(), effort: None });
    let mut req = request();
    req.max_tokens = 16_000;
    p.complete(&req, &mut |_| {}, &Cancel::default()).await.unwrap();

    let bodies = server.await.unwrap();
    assert_eq!(bodies[0]["max_tokens"], 16_000);
    assert_eq!(bodies[1]["max_tokens"], 8_000);
}

#[test]
fn local_openai_requests_carry_the_budgeted_context_window() {
    let mut req = request();
    req.context_window = Some(12_000);
    let local = openai::body("m", &req, None, false, true);
    assert_eq!(local["options"]["num_ctx"], 12_000);
    let hosted = openai::body("m", &req, None, false, false);
    assert!(hosted.get("options").is_none());
}

#[test]
fn indented_fence_is_complete() {
    assert_eq!(crate::message::closed_fence_end("  ```python\n  x = 1\n  ```\n"), Some("  ```python\n  x = 1\n  ```\n".len()));
}

#[test]
fn ollama_native_body_uses_real_context_options() {
    let mut req = request();
    req.context_window = Some(12_000);
    req.max_tokens = 256;
    req.temperature = Some(0.2);
    let body = openai::ollama_body("m", &req, None);
    assert_eq!(body["options"]["num_ctx"], 12_000);
    assert_eq!(body["options"]["num_predict"], 256);
    assert!((body["options"]["temperature"].as_f64().unwrap() - 0.2).abs() < 0.0001);
    assert_eq!(body["truncate"], false);
    assert_eq!(body["shift"], false);
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("stream_options").is_none());
}

#[test]
fn ollama_native_body_uses_structured_output_schema() {
    let mut req = request();
    req.response_schema = Some(json!({"type": "object", "properties": {"code": {"type": "string"}}, "required": ["code"]}));
    let body = openai::ollama_body("m", &req, None);
    assert_eq!(body["format"]["type"], "object");
    assert_eq!(body["format"]["required"], json!(["code"]));
    assert!(body.get("response_format").is_none());
}

#[test]
fn openai_body_uses_json_schema_response_format() {
    let mut req = request();
    req.response_schema = Some(json!({"type": "object", "properties": {"code": {"type": "string"}}, "required": ["code"]}));
    let body = openai::body("m", &req, None, true, false);
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(body["response_format"]["json_schema"]["schema"]["required"], json!(["code"]));
}

#[tokio::test]
async fn ollama_native_stream_preserves_split_unicode() {
    let lines = [
        json!({"message": {"role": "assistant", "content": "hé🙂"}, "done": false}),
        json!({"message": {"role": "assistant", "content": ""}, "done": true, "done_reason": "stop", "prompt_eval_count": 3, "eval_count": 2}),
    ];
    let body = lines.iter().map(|v| v.to_string() + "\n").collect::<String>();
    let (base, server) = serve(vec![(200, body)]).await;
    mark_ollama_endpoint(&base);
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    let (done, text) = run(p).await;
    server.await.unwrap();
    assert_eq!(text, "hé🙂");
    assert_eq!(done.message.text(), "hé🙂");
    assert_eq!(done.usage.input, 3);
    assert_eq!(done.usage.output, 2);
}

#[tokio::test]
async fn ollama_structured_stream_without_done_accepts_complete_json() {
    let lines = [
        json!({"message": {"role": "assistant", "content": "{\"path\":\"x.py\","}, "done": false}),
        json!({"message": {"role": "assistant", "content": "\"code\":\"ok\"}"}, "done": false}),
    ];
    let body = lines.iter().map(|v| v.to_string() + "\n").collect::<String>();
    let (base, server) = serve(vec![(200, body)]).await;
    mark_ollama_endpoint(&base);
    let p = Provider::OpenAi(OpenAi { http: http(), base, key: None, model: "m".into(), effort: None });
    let mut req = request();
    req.response_schema = Some(
        json!({"type": "object", "properties": {"path": {"type": "string"}, "code": {"type": "string"}}, "required": ["path", "code"]}),
    );
    let done = p.complete(&req, &mut |_| {}, &Cancel::default()).await.unwrap();
    server.await.unwrap();
    assert_eq!(done.stop, Stop::EndTurn);
    assert_eq!(done.message.text(), "{\"path\":\"x.py\",\"code\":\"ok\"}");
    assert!(done.usage.output > 0);
}

#[test]
fn ollama_native_body_preserves_tool_names_and_think() {
    let mut req = request();
    req.messages = vec![
        Message {
            role: Role::Assistant,
            blocks: vec![Block::ToolUse { id: "call_1".into(), name: "read".into(), input: json!({"path": "x"}) }],
        },
        Message { role: Role::User, blocks: vec![Block::ToolResult { id: "call_1".into(), content: "ok".into(), is_error: false }] },
    ];
    let body = openai::ollama_body("m", &req, Some("high"));
    assert_eq!(body["think"], "high");
    let tool = body["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap();
    assert_eq!(tool["tool_name"], "read");
}
