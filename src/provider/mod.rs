//! Model providers over raw HTTPS + SSE. No vendor SDKs.

mod anthropic;
mod openai;
mod script;

use std::time::Duration;

use anyhow::{Result, anyhow};
use futures_util::StreamExt;

use crate::cancel::Cancel;
use crate::model::{Completion, Delta, Request};
use crate::sse;

pub use anthropic::Anthropic;
pub use openai::OpenAi;
pub use script::Script;

pub enum Provider {
    Anthropic(Anthropic),
    OpenAi(OpenAi),
    Script(Script),
}

/// A failure worth retrying (rate limit, overload, dropped connection) if nothing was streamed yet.
#[derive(Debug)]
pub struct Transient(pub String);

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Transient {}

const ATTEMPTS: u32 = 6;

impl Provider {
    pub fn label(&self) -> String {
        match self {
            Provider::Anthropic(p) => format!("anthropic/{}", p.model),
            Provider::OpenAi(p) => format!("openai/{}", p.model),
            Provider::Script(_) => "script".into(),
        }
    }

    pub fn set_model(&mut self, model: &str) {
        match self {
            Provider::Anthropic(p) => p.model = model.into(),
            Provider::OpenAi(p) => p.model = model.into(),
            Provider::Script(_) => {}
        }
    }

    /// Streams one completion, retrying transient failures that happen before the first delta.
    pub async fn complete(&self, req: &Request, on: &mut (dyn FnMut(Delta) + Send), cancel: &Cancel) -> Result<Completion> {
        let mut attempt = 0;
        loop {
            let mut streamed = false;
            let mut sink = |d: Delta| {
                streamed = true;
                on(d);
            };
            let result = match self {
                Provider::Anthropic(p) => p.complete(req, &mut sink, cancel).await,
                Provider::OpenAi(p) => p.complete(req, &mut sink, cancel).await,
                Provider::Script(p) => p.complete(req, &mut sink).await,
            };
            match result {
                Err(e) if !streamed && attempt + 1 < ATTEMPTS && e.downcast_ref::<Transient>().is_some() && !cancel.is_fired() => {
                    attempt += 1;
                    let wait = Duration::from_millis(500 * 2u64.pow(attempt));
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = cancel.fired() => return Err(anyhow!("cancelled")),
                    }
                }
                other => return other,
            }
        }
    }
}

/// Sends a request and turns HTTP failures into errors, marking the retryable ones.
pub(crate) async fn send(builder: reqwest::RequestBuilder, cancel: &Cancel) -> Result<reqwest::Response> {
    let resp = tokio::select! {
        r = builder.send() => r.map_err(|e| anyhow!(Transient(format!("network error: {e}"))))?,
        _ = cancel.fired() => return Err(anyhow!("cancelled")),
    };
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.chars().take(500).collect());
    let msg = format!("HTTP {}: {detail}", status.as_u16());
    if status.as_u16() == 429 || status.as_u16() == 529 || status.is_server_error() {
        Err(anyhow!(Transient(msg)))
    } else {
        Err(anyhow!(msg))
    }
}

/// Feeds every SSE event of a streaming response to `f` until it returns `false` or the stream ends.
pub(crate) async fn events(
    resp: reqwest::Response,
    cancel: &Cancel,
    mut f: impl FnMut(sse::Event) -> Result<bool>,
) -> Result<()> {
    let mut stream = resp.bytes_stream();
    let mut parser = sse::Parser::default();
    loop {
        let chunk = tokio::select! {
            c = stream.next() => c,
            _ = cancel.fired() => return Err(anyhow!("cancelled")),
        };
        let Some(chunk) = chunk else { return Ok(()) };
        let chunk = chunk.map_err(|e| anyhow!(Transient(format!("stream interrupted: {e}"))))?;
        for ev in parser.push(&chunk) {
            if !f(ev)? {
                return Ok(());
            }
        }
    }
}

pub(crate) fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(300))
        .user_agent(concat!("keel/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("TLS backend available")
}

/// Parses streamed tool-call JSON. Invalid or truncated input is passed through under a marker
/// key so the tool reports it to the model instead of the turn failing.
pub(crate) fn tool_input(raw: &str) -> serde_json::Value {
    if raw.trim().is_empty() {
        return serde_json::json!({});
    }
    serde_json::from_str(raw).unwrap_or_else(|_| serde_json::json!({ "_invalid_json": raw }))
}

#[cfg(test)]
mod tests;
