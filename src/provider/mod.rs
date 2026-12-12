//! Model providers over raw HTTPS + SSE. No vendor SDKs.

mod anthropic;
mod openai;
mod responses;
mod script;

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Result, anyhow};
use futures_util::StreamExt;

use crate::cancel::Cancel;
use crate::message::{Completion, Delta, Request};
use crate::sse;

static MODEL_REQUESTS: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| tokio::sync::Semaphore::new(64));

pub use anthropic::Anthropic;
pub use openai::OpenAi;
pub use responses::{Auth, Responses};
pub use script::Script;

/// What a local server says about the selected model. Probe results are facts about the server,
/// not assumptions inferred from the model name.
#[derive(Clone, Debug, Default)]
pub struct Capability {
    pub context: Option<usize>,
    pub max_output: Option<u32>,
    pub native_tools: Option<bool>,
    pub quantization: Option<String>,
    pub family: Option<String>,
    pub parameter_size: Option<String>,
    pub template: Option<String>,
    pub thinking: Option<bool>,
}

pub(crate) fn local_endpoint(base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base) else { return false };
    let Some(host) = url.host_str() else { return false };
    host.eq_ignore_ascii_case("localhost") || host == "::1" || host.starts_with("127.")
}

/// Endpoints whose first byte can legitimately take minutes: local servers can still be loading a
/// model, private-network servers often front a queued upstream, and NVIDIA Build explicitly queues
/// requests under congestion. Cutting these off early duplicates load and makes congestion worse.
pub(crate) fn patient_endpoint(base: &str) -> bool {
    if local_endpoint(base) {
        return true;
    }
    let Ok(url) = reqwest::Url::parse(base) else { return false };
    let Some(host) = url.host_str() else { return false };
    if host.eq_ignore_ascii_case("integrate.api.nvidia.com") {
        return true;
    }
    host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    })
}

pub enum Provider {
    Anthropic(Anthropic),
    OpenAi(OpenAi),
    Responses(Responses),
    Script(Script),
}

/// How hard the model thinks before it answers. `/think` and ctrl+t set a process-wide level that
/// every request uses from its next call, subagents included; config `effort` is the default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub const ALL: [Effort; 5] = [Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh, Effort::Max];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "minimal" | "low" => Effort::Low,
            "medium" | "med" => Effort::Medium,
            "high" => Effort::High,
            "xhigh" | "extra" | "extra-high" => Effort::Xhigh,
            "max" | "maximum" => Effort::Max,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|e| *e == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// OpenAI reasoning models stop at `high`.
    fn openai(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            _ => "high",
        }
    }

    /// Thinking tokens for Claude models that take a budget instead of an effort.
    pub fn budget(self) -> u32 {
        match self {
            Effort::Low => 2_048,
            Effort::Medium => 8_192,
            Effort::High => 16_384,
            Effort::Xhigh => 32_768,
            Effort::Max => 63_999,
        }
    }
}

static EFFORT: std::sync::Mutex<Option<Effort>> = std::sync::Mutex::new(None);

pub(crate) fn deepseek_v4(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("deepseek") && model.contains("v4")
}

pub(crate) fn kimi_k3(model: &str) -> bool {
    model.to_ascii_lowercase().contains("kimi-k3")
}

fn kimi_effort(level: Effort) -> serde_json::Value {
    match level {
        Effort::Low => serde_json::json!("low"),
        Effort::Medium => serde_json::json!("medium"),
        Effort::High | Effort::Xhigh => serde_json::json!("high"),
        Effort::Max => serde_json::json!("max"),
    }
}

fn deepseek_effort(level: Effort) -> serde_json::Value {
    match level {
        Effort::Low => serde_json::json!("low"),
        // DeepSeek V4 rejects the OpenAI-style `medium`; use the nearest higher supported
        // level rather than silently weakening an explicit user choice.
        Effort::Medium => serde_json::json!("high"),
        Effort::High => serde_json::json!("high"),
        Effort::Xhigh => serde_json::json!("xhigh"),
        Effort::Max => serde_json::json!("max"),
    }
}

fn parse_deepseek_effort(raw: &str) -> Option<serde_json::Value> {
    Effort::parse(raw).map(deepseek_effort)
}

/// Translates a reasoning level into the shape a model actually accepts. Unknown compatible
/// servers keep the conservative legacy behavior: session effort is sent only when the endpoint
/// is OpenAI itself or the user explicitly configured effort for that endpoint.
pub(crate) fn openai_effort_value(
    model: &str,
    session: Option<Effort>,
    configured: Option<&str>,
    official: bool,
) -> Option<serde_json::Value> {
    if deepseek_v4(model) {
        if let Some(level) = session {
            return Some(deepseek_effort(level));
        }
        if let Some(raw) = configured {
            return Some(parse_deepseek_effort(raw).unwrap_or_else(|| serde_json::json!(raw)));
        }
        let lower = model.to_ascii_lowercase();
        return (lower.contains("flash") || lower.contains("-free")).then(|| deepseek_effort(Effort::Low));
    }
    if kimi_k3(model) {
        if let Some(level) = session {
            return Some(kimi_effort(level));
        }
        if let Some(raw) = configured {
            return Some(Effort::parse(raw).map(kimi_effort).unwrap_or_else(|| serde_json::json!(raw)));
        }
        // The endpoint default is already low; omitting the field avoids pinning behavior that
        // NVIDIA can tune server-side.
        return None;
    }
    session
        .filter(|_| official || configured.is_some())
        .map(|e| serde_json::json!(e.openai()))
        .or_else(|| configured.map(|e| serde_json::json!(e)))
}

static OLLAMA_ENDPOINTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

fn endpoint_key(base: &str) -> String {
    base.trim_end_matches('/').trim_end_matches("/v1").to_ascii_lowercase()
}

pub(crate) fn mark_ollama_endpoint(base: &str) {
    OLLAMA_ENDPOINTS.lock().unwrap_or_else(|p| p.into_inner()).insert(endpoint_key(base));
}

pub(crate) fn is_ollama_endpoint(base: &str) -> bool {
    OLLAMA_ENDPOINTS.lock().unwrap_or_else(|p| p.into_inner()).contains(&endpoint_key(base))
}

pub fn set_effort(e: Effort) {
    *EFFORT.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
}

/// The level chosen in this process, if any.
pub fn effort() -> Option<Effort> {
    *EFFORT.lock().unwrap_or_else(|p| p.into_inner())
}

/// A failure worth retrying (rate limit, overload, dropped connection) if nothing was streamed yet.
#[derive(Debug)]
pub struct Transient {
    pub message: String,
    pub retry_after: Option<Duration>,
}

impl Transient {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), retry_after: None }
    }

    pub fn after(message: impl Into<String>, retry_after: Option<Duration>) -> Self {
        Self { message: message.into(), retry_after }
    }
}

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Transient {}

const ATTEMPTS: u32 = 10;
const CONGESTION_ATTEMPTS: u32 = 20;
const STREAM_IDLE: Duration = Duration::from_secs(90);
const KEEPALIVE_IDLE: Duration = Duration::from_secs(900);

fn retry_wait(attempt: u32) -> Duration {
    Duration::from_millis(500u64.saturating_mul(2u64.saturating_pow(attempt)).min(8_000))
}

fn endpoint_congested(transient: &Transient) -> bool {
    let message = transient.message.to_ascii_lowercase();
    transient.message.starts_with("HTTP 429")
        || transient.message.starts_with("HTTP 529")
        || message.contains("too many requests")
        || message.contains("overloaded")
        || message.contains("max_wait_ms limit reached")
}

fn transient_wait(transient: &Transient, attempt: u32) -> Duration {
    let base = retry_wait(attempt);
    let explicit = transient.retry_after.unwrap_or(Duration::ZERO).min(Duration::from_secs(120));
    let message = transient.message.to_ascii_lowercase();
    let congested = if transient.message.starts_with("HTTP 429")
        || transient.message.starts_with("HTTP 529")
        || message.contains("too many requests")
    {
        Duration::from_secs(20)
    } else if message.contains("max_wait_ms limit reached") || message.contains("overloaded") {
        Duration::from_secs(15)
    } else {
        Duration::ZERO
    };
    base.max(explicit).max(congested)
}

/// Endpoints that turned out to speak the other wire protocol; later requests go straight to it.
static FLIPPED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// 404/405 on the first request means the endpoint does not serve this protocol's route.
fn wrong_protocol(e: &anyhow::Error) -> bool {
    let m = e.to_string();
    m.starts_with("HTTP 404") || m.starts_with("HTTP 405")
}

fn catalog_capability(v: &serde_json::Value, model: &str) -> Option<Capability> {
    let item = v.get("data")?.as_array()?.iter().find(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(model))?;
    Some(Capability {
        context: limit(item, &["/context_window", "/context_length", "/max_context_tokens", "/meta/n_ctx", "/max_input_tokens"]),
        max_output: limit(item, &["/max_output_tokens", "/max_completion_tokens", "/max_tokens", "/meta/max_output_tokens"]),
        native_tools: item.get("supports_tools").and_then(serde_json::Value::as_bool),
        quantization: None,
        family: item.get("owned_by").and_then(serde_json::Value::as_str).map(str::to_string),
        parameter_size: item.pointer("/meta/n_params").and_then(serde_json::Value::as_u64).map(|n| format!("{:.2}B", n as f64 / 1e9)),
        template: None,
        thinking: item.get("supports_thinking").and_then(serde_json::Value::as_bool),
    })
}

fn limit<T: TryFrom<u64>>(v: &serde_json::Value, paths: &[&str]) -> Option<T> {
    paths.iter().find_map(|path| v.pointer(path)?.as_u64().filter(|&n| n > 0)?.try_into().ok())
}

fn llama_capability(v: &serde_json::Value, model: &str) -> Option<Capability> {
    if v.get("model_alias")?.as_str()? != model {
        return None;
    }
    let settings = v.get("default_generation_settings")?;
    Some(Capability {
        context: limit(settings, &["/n_ctx"]),
        max_output: limit(settings, &["/params/n_predict", "/n_predict"]),
        native_tools: v.pointer("/chat_template_caps/supports_tool_calls").and_then(serde_json::Value::as_bool),
        template: v.get("chat_template").and_then(serde_json::Value::as_str).map(str::to_string),
        ..Capability::default()
    })
}

fn ollama_capability(v: &serde_json::Value) -> Option<Capability> {
    if v.get("model_info").is_none() && v.get("capabilities").is_none() && v.get("details").is_none() {
        return None;
    }
    let parameter = |name: &str| {
        v.get("parameters")?.as_str()?.lines().find_map(|line| {
            let (key, val) = line.trim().split_once(char::is_whitespace)?;
            (key == name).then(|| val.trim().parse::<u32>().ok().filter(|&n| n > 0)).flatten()
        })
    };
    let trained = v.get("model_info").and_then(serde_json::Value::as_object).and_then(|info| {
        info.iter().filter(|(k, _)| k.ends_with(".context_length")).filter_map(|(_, value)| value.as_u64()?.try_into().ok()).min()
    });
    let configured = parameter("num_ctx").and_then(|n| usize::try_from(n).ok());
    Some(Capability {
        context: configured.into_iter().chain(trained).min(),
        max_output: parameter("num_predict").or_else(|| limit(v, &["/max_output_tokens"])),
        native_tools: v
            .get("capabilities")
            .and_then(serde_json::Value::as_array)
            .map(|caps| caps.iter().any(|c| c.as_str() == Some("tools"))),
        quantization: v.pointer("/details/quantization_level").and_then(serde_json::Value::as_str).map(str::to_string),
        family: v
            .pointer("/details/family")
            .or_else(|| v.pointer("/model_info/general.architecture"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        parameter_size: v.pointer("/details/parameter_size").and_then(serde_json::Value::as_str).map(str::to_string),
        template: v.get("template").and_then(serde_json::Value::as_str).map(str::to_string),
        thinking: None,
    })
}

impl Provider {
    fn base(&self) -> &str {
        match self {
            Provider::Anthropic(p) => &p.base,
            Provider::OpenAi(p) => &p.base,
            Provider::Responses(p) => &p.base,
            Provider::Script(_) => "",
        }
    }

    fn flipped(&self) -> Option<Provider> {
        FLIPPED.lock().unwrap().iter().any(|b| b == self.base()).then(|| self.other()).flatten()
    }

    /// The same endpoint, key and model spoken through the other wire protocol.
    fn other(&self) -> Option<Provider> {
        Some(match self {
            Provider::Anthropic(p) => Provider::OpenAi(OpenAi {
                http: p.http.clone(),
                base: format!("{}/v1", p.base.trim_end_matches('/')),
                key: Some(p.key.clone()).filter(|k| !k.is_empty()),
                model: p.model.clone(),
                effort: None,
            }),
            Provider::OpenAi(p) => Provider::Anthropic(Anthropic {
                http: p.http.clone(),
                base: p.base.trim_end_matches('/').trim_end_matches("/v1").to_string(),
                key: p.key.clone().unwrap_or_default(),
                model: p.model.clone(),
                effort: p.effort.clone(),
            }),
            Provider::Responses(_) | Provider::Script(_) => return None,
        })
    }

    pub fn label(&self) -> String {
        if let Some(o) = self.flipped() {
            return o.label_here();
        }
        self.label_here()
    }

    fn label_here(&self) -> String {
        match self {
            Provider::Anthropic(p) => format!("anthropic/{}", p.model),
            Provider::OpenAi(p) => format!("openai/{}", p.model),
            Provider::Responses(p) if matches!(p.auth, Auth::ChatGpt) => format!("chatgpt/{}", p.model),
            Provider::Responses(p) => format!("openai/{}", p.model),
            Provider::Script(_) => "script".into(),
        }
    }

    /// The thinking level requests use now: the one chosen in this process, else the configured one.
    pub fn effort_level(&self) -> Option<Effort> {
        if let Provider::Script(script) = self {
            return script.effort_override.or_else(effort);
        }
        effort().or_else(|| {
            let configured = match self {
                Provider::Anthropic(p) => p.effort.as_deref(),
                Provider::OpenAi(p) => p.effort.as_deref(),
                Provider::Responses(p) => p.effort.as_deref(),
                Provider::Script(_) => None,
            };
            configured.and_then(Effort::parse)
        })
    }

    pub fn set_model(&mut self, model: &str) {
        match self {
            Provider::Anthropic(p) => p.model = model.into(),
            Provider::OpenAi(p) => p.model = model.into(),
            Provider::Responses(p) => p.model = model.into(),
            Provider::Script(_) => {}
        }
    }

    /// Clone an OpenAI-compatible provider with another model on the same endpoint.
    /// Used for local generator cascades where a small draft model proposes candidates and
    /// deterministic project checks decide truth.
    pub fn clone_with_model(&self, model: &str) -> Option<Self> {
        match self {
            Provider::OpenAi(p) => Some(Provider::OpenAi(openai::OpenAi {
                http: p.http.clone(),
                base: p.base.clone(),
                key: p.key.clone(),
                model: model.into(),
                effort: p.effort.clone(),
            })),
            _ => None,
        }
    }

    /// Stable endpoint identity used by local behavioral caches.
    pub fn endpoint(&self) -> String {
        self.base().trim_end_matches('/').to_string()
    }

    /// Whether this endpoint is on the same machine, where small local models are the common case.
    pub fn is_local(&self) -> bool {
        let Provider::OpenAi(p) = self else { return false };
        local_endpoint(&p.base)
    }

    /// Whether the wire protocol can enforce a JSON schema for internal structured generation.
    pub fn supports_structured_outputs(&self) -> bool {
        match self {
            // Ollama's structured-output behavior is verified locally. OpenAI-hosted support is
            // model-dependent, so host alone is not enough evidence to select a hard schema.
            Provider::OpenAi(p) => is_ollama_endpoint(&p.base),
            _ => false,
        }
    }

    /// Best-effort cancellation of server-side local generation after a client deadline.
    /// This is meaningful for Ollama, where closing the response stream does not necessarily
    /// stop llama.cpp from continuing to consume CPU.
    pub async fn stop_local_model(&self) {
        let Provider::OpenAi(p) = self else { return };
        if self.is_local() && is_ollama_endpoint(&p.base) {
            p.stop_ollama_model().await;
        }
    }

    pub fn script_path(&self) -> Option<&std::path::Path> {
        match self {
            Provider::Script(p) => p.path.as_deref(),
            _ => None,
        }
    }

    pub fn model_name(&self) -> Option<&str> {
        match self {
            Provider::Anthropic(p) => Some(&p.model),
            Provider::OpenAi(p) => Some(&p.model),
            Provider::Responses(p) => Some(&p.model),
            Provider::Script(_) => None,
        }
    }

    /// Queries OpenAI-compatible servers for model metadata. Ollama exposes the richest local
    /// facts; hosted catalogs sometimes expose context/tool facts through `/models` instead.
    pub async fn probe(&self) -> Option<Capability> {
        let Provider::OpenAi(p) = self else { return None };
        let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().ok()?;
        let fetch =
            |req: reqwest::RequestBuilder| async { req.send().await.ok()?.error_for_status().ok()?.json::<serde_json::Value>().await.ok() };
        let get = |url: String| {
            let req = client.get(url);
            match &p.key {
                Some(key) => req.bearer_auth(key),
                None => req,
            }
        };
        let models = fetch(get(format!("{}/models", p.base.trim_end_matches('/'))));
        if !self.is_local() {
            return catalog_capability(&models.await?, &p.model);
        }
        let root = p.base.trim_end_matches('/').trim_end_matches("/v1");
        let show = client.post(format!("{root}/api/show")).json(&serde_json::json!({"model": p.model, "verbose": true}));
        let props = fetch(get(format!("{root}/props")));
        let (models, props, show, version) = tokio::join!(models, props, fetch(show), fetch(get(format!("{root}/api/version"))));
        // Partial Ollama-compatibility layers may implement `/api/show` while still serving
        // OpenAI-shaped chat. Require the version endpoint before selecting the native wire format.
        let ollama = show.as_ref().and_then(ollama_capability);
        if ollama.is_some() && version.as_ref().and_then(|v| v.get("version")).is_some_and(serde_json::Value::is_string) {
            mark_ollama_endpoint(&p.base);
        }
        let catalog = models.as_ref().and_then(|v| catalog_capability(v, &p.model));
        let native = props.as_ref().and_then(|v| llama_capability(v, &p.model)).or(ollama);
        match (native, catalog) {
            (Some(mut native), Some(catalog)) => {
                native.context = native.context.or(catalog.context);
                native.max_output = native.max_output.or(catalog.max_output);
                native.native_tools = native.native_tools.or(catalog.native_tools);
                native.family = native.family.or(catalog.family);
                native.parameter_size = native.parameter_size.or(catalog.parameter_size);
                native.thinking = native.thinking.or(catalog.thinking);
                Some(native)
            }
            (native, catalog) => native.or(catalog),
        }
    }

    /// Streams one completion. If the endpoint rejects this protocol's route before anything was
    /// streamed, the other protocol is tried once and kept for the rest of the process.
    pub async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let _permit = MODEL_REQUESTS.acquire().await.expect("model request semaphore is never closed");
        if let Some(o) = self.flipped() {
            return o.complete_here(req, on, cancel).await;
        }
        match self.complete_here(req, on, cancel).await {
            Err(e) if wrong_protocol(&e) && !cancel.is_fired() => {
                let Some(o) = self.other() else { return Err(e) };
                let done = o.complete_here(req, on, cancel).await.map_err(|_| e)?;
                FLIPPED.lock().unwrap().push(self.base().to_string());
                eprintln!("eviq: this endpoint speaks the other API protocol; switched to {}", o.label_here());
                Ok(done)
            }
            r => r,
        }
    }

    /// Streams one completion. Transient failures before the first delta are retried with
    /// backoff; a stream that drops after output began is asked for again, at most twice, and
    /// only the attempt that completes is kept.
    async fn complete_here(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let mut attempt = 0;
        let mut congestion_attempt = 0;
        let mut restarts = 0;
        loop {
            let mut streamed = false;
            let mut sink = |d: Delta| {
                streamed = true;
                on(d);
            };
            let result = match self {
                Provider::Anthropic(p) => p.complete(req, &mut sink, cancel).await,
                Provider::OpenAi(p) => p.complete(req, &mut sink, cancel).await,
                Provider::Responses(p) => p.complete(req, &mut sink, cancel).await,
                Provider::Script(p) => p.complete(req, &mut sink, cancel).await,
            };
            match result {
                Err(e) if e.downcast_ref::<Transient>().is_some() && !cancel.is_fired() => {
                    let max_stream_restarts = if self.is_local() && req.response_schema.is_some() { 0 } else { 2 };
                    let congested = e.downcast_ref::<Transient>().is_some_and(endpoint_congested);
                    let wait = if !streamed && congested && congestion_attempt + 1 < CONGESTION_ATTEMPTS {
                        congestion_attempt += 1;
                        let wait = transient_wait(e.downcast_ref::<Transient>().expect("checked transient"), congestion_attempt);
                        on(Delta::Notice(format!("The model endpoint is busy ({e}); waiting {}s.", wait.as_secs())));
                        wait
                    } else if !streamed && attempt + 1 < ATTEMPTS {
                        attempt += 1;
                        let wait = e.downcast_ref::<Transient>().map_or_else(|| retry_wait(attempt), |t| transient_wait(t, attempt));
                        on(Delta::Notice(format!("The model endpoint failed ({e}); retrying in {}s.", wait.as_secs())));
                        wait
                    } else if streamed && restarts < max_stream_restarts {
                        restarts += 1;
                        on(Delta::Notice(format!("The response was cut off ({e}); asking again.")));
                        Duration::from_secs(1)
                    } else {
                        return Err(e);
                    };
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = cancel.fired() => return Err(anyhow!("cancelled")),
                    }
                }
                other => return other,
            }
        }
    }

    /// One cheap authenticated request (listing models) that shows whether the endpoint and the
    /// key work, for `eviq doctor`.
    pub async fn reach(&self) -> Result<String> {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(8)).build()?;
        let models = |base: &str| format!("{}/models", base.trim_end_matches('/'));
        let req = match self {
            Provider::Anthropic(p) => client
                .get(format!("{}/v1/models", p.base.trim_end_matches('/')))
                .header("x-api-key", &p.key)
                .header("anthropic-version", "2023-06-01"),
            Provider::OpenAi(p) => match &p.key {
                Some(k) => client.get(models(&p.base)).bearer_auth(k),
                None => client.get(models(&p.base)),
            },
            Provider::Responses(p) => match &p.auth {
                Auth::Key(k) => client.get(models(&p.base)).bearer_auth(k),
                Auth::ChatGpt => client.get(models(&p.base)).bearer_auth(crate::chatgpt::access_token(&client).await?),
            },
            Provider::Script(_) => return Ok("scripted, no endpoint".into()),
        };
        let status = req.send().await?.status();
        if status.is_success() {
            Ok(format!("reachable, key accepted ({})", status.as_u16()))
        } else {
            anyhow::bail!("the endpoint answered {status}")
        }
    }

    /// A response budget that leaves room for reasoning on models that think before answering.
    pub fn default_max_tokens(&self) -> u32 {
        match self {
            Provider::Anthropic(p) if anthropic::Generation::of(&p.model).adaptive => 32_000,
            Provider::Anthropic(_) => 8_192,
            Provider::Responses(_) => 32_000,
            Provider::OpenAi(p) if p.base.contains("api.openai.com") || kimi_k3(&p.model) => 16_384,
            Provider::OpenAi(_) | Provider::Script(_) => 4_096,
        }
    }
}

/// Sends a request and turns HTTP failures into errors, marking the retryable ones.
pub(crate) async fn send(builder: reqwest::RequestBuilder, cancel: &Cancel) -> Result<reqwest::Response> {
    let patient = builder.try_clone().and_then(|probe| probe.build().ok()).is_some_and(|req| patient_endpoint(req.url().as_str()));
    let start_timeout = if patient { Duration::from_secs(300) } else { STREAM_IDLE };
    let resp = tokio::select! {
        r = tokio::time::timeout(start_timeout, builder.send()) => match r {
            Ok(r) => r.map_err(|e| if e.is_connect() {
                // The endpoint does not exist at all; retrying will never reach it.
                anyhow!("cannot connect to the model endpoint: {e}")
            } else {
                anyhow!(Transient::new(format!("network error: {e}")))
            })?,
            Err(_) => return Err(anyhow!(Transient::new(format!("the model endpoint did not start responding within {}s", start_timeout.as_secs())))),
        },
        _ = cancel.fired() => return Err(anyhow!("cancelled")),
    };
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let body = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.chars().take(500).collect());
    let msg = format!("HTTP {}: {detail}", status.as_u16());
    if status.as_u16() == 429 || status.as_u16() == 529 || status.is_server_error() {
        Err(anyhow!(Transient::after(msg, retry_after)))
    } else {
        Err(anyhow!(msg))
    }
}

/// Reads the next response chunk, treating a long silent stream as a transient stall instead of
/// waiting minutes for a gateway that may never finish the response.
async fn next_stream_chunk_within<S>(stream: &mut S, cancel: &Cancel, idle: Duration) -> Result<Option<bytes::Bytes>>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    tokio::select! {
        c = tokio::time::timeout(idle, stream.next()) => match c {
            Ok(Some(Ok(chunk))) => Ok(Some(chunk)),
            Ok(Some(Err(e))) => Err(anyhow!(Transient::new(format!("stream interrupted: {e}")))),
            Ok(None) => Ok(None),
            Err(_) => Err(anyhow!(Transient::new(format!("the response stream stalled for {}s", idle.as_secs())))),
        },
        _ = cancel.fired() => Err(anyhow!("cancelled")),
    }
}

/// Feeds every SSE event of a streaming response to `f` until it returns `false` or the stream ends.
pub(crate) async fn events(resp: reqwest::Response, cancel: &Cancel, f: impl FnMut(sse::Event) -> Result<bool>) -> Result<()> {
    let idle = if patient_endpoint(resp.url().as_str()) { Duration::from_secs(300) } else { STREAM_IDLE };
    events_from_stream(resp.bytes_stream(), cancel, idle, KEEPALIVE_IDLE, f).await
}

async fn events_from_stream(
    mut stream: impl futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
    cancel: &Cancel,
    idle: Duration,
    keepalive_idle: Duration,
    mut f: impl FnMut(sse::Event) -> Result<bool>,
) -> Result<()> {
    let keepalive_idle = keepalive_idle.max(idle);
    let mut parser = sse::Parser::default();
    let mut last_event = std::time::Instant::now();
    while let Some(chunk) = next_stream_chunk_within(&mut stream, cancel, idle).await? {
        let events = parser.push(&chunk);
        if events.is_empty() {
            if last_event.elapsed() > keepalive_idle {
                return Err(anyhow!(Transient::new(format!("the response stream produced no events for {}s", keepalive_idle.as_secs()))));
            }
            continue;
        }
        last_event = std::time::Instant::now();
        for ev in events {
            if !f(ev)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).read_timeout(Duration::from_secs(300))
}

/// Minimal containers may not carry an operating-system certificate bundle. Prefer the platform
/// verifier when it is available, but keep Mozilla's embedded roots as a fallback so copying the
/// Eviq binary into such a container cannot make every HTTPS provider panic before the first turn.
fn embedded_tls_config() -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut config = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    config
}

pub(crate) fn http() -> reqwest::Client {
    http_builder().build().unwrap_or_else(|system_error| {
        http_builder()
            .use_preconfigured_tls(embedded_tls_config())
            .build()
            .unwrap_or_else(|embedded_error| panic!("TLS backend unavailable (platform: {system_error}; embedded roots: {embedded_error})"))
    })
}

/// Parses streamed tool-call JSON; only repair trailing commas outside strings.
pub(crate) fn tool_input(raw: &str) -> serde_json::Value {
    if raw.trim().is_empty() {
        return serde_json::json!({});
    }
    serde_json::from_str(raw)
        .or_else(|_| serde_json::from_str(&without_trailing_commas(raw)))
        .unwrap_or_else(|_| serde_json::json!({ "_invalid_json": raw }))
}

fn without_trailing_commas(raw: &str) -> String {
    let (mut quoted, mut escaped, mut previous) = (false, false, None);
    let mut out = String::with_capacity(raw.len());
    for (i, ch) in raw.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
        } else if ch == ',' && !matches!(previous, None | Some('{' | '[' | ',' | ':')) && raw[i + 1..].trim_start().starts_with(['}', ']'])
        {
            continue;
        }
        if !ch.is_whitespace() {
            previous = Some(ch);
        }
        out.push(ch);
    }
    out
}

/// Tool calls some local models write into their text instead of the tool-call channel:
/// `<tool_call>{...}</tool_call>` or a JSON object naming a known tool, fenced under any language tag. Returns the calls
/// and the text with them removed.
fn parse_call_json(raw: &str) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str(raw) {
        return Some(v);
    }
    use std::sync::LazyLock;
    static NAME_TYPOS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#""name:\s*"([A-Za-z_][A-Za-z0-9_]*)""#).unwrap());
    let fixed = NAME_TYPOS.replace_all(raw, r#""name": "$1""#);
    serde_json::from_str(&without_trailing_commas(fixed.as_ref())).ok()
}

fn malformed_name_end(slice: &str, pos: usize) -> Option<usize> {
    let bytes = slice.as_bytes();
    if !slice.get(pos..)?.starts_with("\"name:") {
        return None;
    }
    let mut i = pos + "\"name:".len();
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() && bytes[i] != b'"' {
        i += 1;
    }
    (i < bytes.len()).then_some(i + 1)
}

pub(crate) fn object_end(text: &str, start: usize) -> Option<usize> {
    let slice = text.get(start..)?;
    let bytes = slice.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0;
    while i < bytes.len() {
        if !in_string && let Some(end) = malformed_name_end(slice, i) {
            i = end;
            continue;
        }
        let ch = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match ch {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn call_parts(v: &serde_json::Value, tools: &[crate::message::ToolSpec]) -> Option<(String, serde_json::Value)> {
    let name = v["name"].as_str().filter(|n| tools.iter().any(|t| t.name == *n))?;
    let mut args =
        v.get("arguments").or_else(|| v.get("parameters")).or_else(|| v.get("input")).cloned().unwrap_or_else(|| serde_json::json!({}));
    if let Some(s) = args.as_str() {
        args = tool_input(s);
    }
    Some((name.to_string(), args))
}

fn inside_array(text: &str, end: usize) -> bool {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut in_code = false;
    let mut escaped = false;
    for ch in text[..end].chars() {
        if ch == '`' && !in_string {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

pub(crate) fn calls_in_text(text: &str, tools: &[crate::message::ToolSpec]) -> (Vec<(String, serde_json::Value)>, String) {
    use std::sync::LazyLock;
    static CALL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?s)<tool_call>\s*(\{.*?\})\s*</tool_call>|```[\w+-]*\s*(\{.*?\})\s*```").unwrap());
    let mut calls = Vec::new();
    let mut rest = String::new();
    let mut last = 0;
    for c in CALL.captures_iter(text) {
        let json = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
        let Some(v) = parse_call_json(json) else { continue };
        let Some((name, args)) = call_parts(&v, tools) else { continue };
        let m = c.get(0).unwrap();
        rest.push_str(&text[last..m.start()]);
        last = m.end();
        calls.push((name, args));
    }
    rest.push_str(&text[last..]);
    if calls.is_empty() {
        // Bare JSON objects, including multiline objects embedded in prose. Extraction is balanced,
        // so a trailing explanation cannot make the call unrecoverable.
        let mut kept = String::new();
        let mut copied = 0;
        let mut scan = 0;
        while scan < text.len() {
            let Some(rel) = text[scan..].find('{') else { break };
            let start = scan + rel;
            let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
            if !text[line_start..start].trim().is_empty() {
                scan = start + 1;
                continue;
            }
            let in_fence = text[..start].lines().filter(|line| line.trim_start().starts_with("```")).count() % 2 == 1;
            if in_fence || inside_array(text, start) {
                scan = start + 1;
                continue;
            }
            let Some(end) = object_end(text, start) else {
                scan = start + 1;
                continue;
            };
            let parsed = parse_call_json(text[start..end].trim()).ok_or(()).ok();
            if let Some(v) = parsed
                && let Some((name, args)) = call_parts(&v, tools)
            {
                kept.push_str(&text[copied..start]);
                copied = end;
                calls.push((name, args));
                scan = end;
                continue;
            }
            scan = start + 1;
        }
        if !calls.is_empty() {
            kept.push_str(&text[copied..]);
            rest = kept;
        }
    }
    (calls, rest.trim().to_string())
}

/// Holds back streamed text that may be a text-embedded tool call (a line starting with `{`,
/// `<tool_call>`, or a code fence opening with `{`) until it is complete, then hides it if it was one.
/// Everything else streams through immediately.
pub(crate) struct Gate<'a> {
    tools: &'a [crate::message::ToolSpec],
    held: String,
    line_start: bool,
    /// Drop the newline that ended a hidden call, so it leaves no blank line.
    swallow_newline: bool,
}

impl<'a> Gate<'a> {
    pub fn new(tools: &'a [crate::message::ToolSpec]) -> Self {
        Self { tools, held: String::new(), line_start: true, swallow_newline: false }
    }

    pub fn push(&mut self, s: &str) -> String {
        let mut out = String::new();
        for ch in s.chars() {
            if std::mem::take(&mut self.swallow_newline) && ch == '\n' {
                continue;
            }
            if self.held.is_empty() {
                if !self.tools.is_empty() && self.line_start && matches!(ch, '{' | '<' | '`') {
                    self.held.push(ch);
                    continue;
                }
                out.push(ch);
                self.line_start = ch == '\n' || (self.line_start && ch.is_whitespace());
                continue;
            }
            self.held.push(ch);
            match self.verdict() {
                Some(true) => out.push_str(&self.release()),
                Some(false) => {
                    self.line_start = false;
                    out.push_str(&std::mem::take(&mut self.held));
                }
                None => {}
            }
        }
        out
    }

    pub fn finish(&mut self) -> String {
        self.release()
    }

    /// `Some(true)`: complete candidate, `Some(false)`: cannot be a call, `None`: undecided.
    fn verdict(&self) -> Option<bool> {
        let h = self.held.as_str();
        if h.len() > 20_000 {
            return Some(false);
        }
        if h.starts_with('<') {
            const TAG: &str = "<tool_call>";
            if !(TAG.starts_with(h) || h.starts_with(TAG)) {
                return Some(false);
            }
            return h.contains("</tool_call>").then_some(true);
        }
        if h.starts_with('`') {
            if !("```".starts_with(h) || h.starts_with("```")) {
                return Some(false);
            }
            let rest = h.get(3..)?;
            let Some(nl) = rest.find('\n') else { return (rest.len() > 8).then_some(false) };
            // Any fence may hold a call; one whose body does not open with `{` streams at once.
            match rest[nl..].trim_start().chars().next() {
                None => return None,
                Some('{') => {}
                Some(_) if rest[..nl].trim().is_empty() => {}
                Some(_) => return Some(false),
            }
            return rest[nl..].contains("```").then_some(true);
        }
        if h.starts_with('{') {
            return object_end(h, 0).map(|_| true).or(None);
        }
        h.ends_with('\n').then_some(true)
    }

    fn release(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        let (calls, rest) = calls_in_text(&held, self.tools);
        let hidden = !calls.is_empty();
        let out = if hidden { rest } else { held };
        self.line_start = out.is_empty() || out.ends_with('\n');
        self.swallow_newline = hidden && out.is_empty();
        out
    }
}

#[cfg(test)]
mod tests;
