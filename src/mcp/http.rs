use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{StatusCode, Url};
use serde_json::Value;

use crate::network::{Destinations, HttpClient, http_client};
use crate::sse::Parser;

const MAX_RESPONSE: usize = 4 * 1024 * 1024;

pub(super) struct Transport {
    http: HttpClient,
    url: Url,
    session: Mutex<Option<HeaderValue>>,
    version: OnceLock<&'static str>,
    authorization: Option<HeaderValue>,
}

impl Transport {
    pub(super) async fn new(url: &str, name: &str, session: &str, oauth: Option<&super::OAuthConfig>) -> Result<Self> {
        let url = Url::parse(url).map_err(|_| anyhow::anyhow!("invalid MCP URL"))?;
        let loopback = url
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback());
        ensure!(
            (url.scheme() == "https" || (url.scheme() == "http" && loopback))
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none(),
            "MCP URL must use HTTPS without user info or a fragment (HTTP is allowed for loopback IPs)"
        );
        let authorization = oauth.map(|cfg| super::oauth::authorization(name, url.as_str(), cfg)).transpose()?;
        let http = http_client(builder(), &format!("mcp:{name}"), Some(session), Destinations::ConfiguredService).await?;
        let mut transport = Self::with_client(url, http);
        transport.authorization = authorization;
        Ok(transport)
    }

    fn with_client(url: Url, http: HttpClient) -> Self {
        Self { http, url, session: Mutex::new(None), version: OnceLock::new(), authorization: None }
    }

    pub(super) fn negotiate(&self, result: &Value) -> Result<()> {
        let version = match result["protocolVersion"].as_str() {
            Some(super::PROTOCOL) => super::PROTOCOL,
            Some("2025-03-26") => "2025-03-26",
            _ => bail!("MCP server selected an unsupported protocol version"),
        };
        self.version.set(version).map_err(|_| anyhow::anyhow!("MCP protocol already negotiated"))
    }

    pub(super) async fn post(&self, msg: &Value, id: Option<u64>, limit: Duration) -> Result<Value> {
        tokio::time::timeout(limit, self.exchange(msg, id)).await.map_err(|_| anyhow::anyhow!("MCP HTTP request timed out"))?
    }

    async fn exchange(&self, msg: &Value, id: Option<u64>) -> Result<Value> {
        let mut req = self.http.post(self.url.clone()).header("accept", "application/json, text/event-stream").json(msg);
        if let Some(value) = &self.authorization {
            req = req.header(AUTHORIZATION, value.clone());
        }
        if let Some(version) = self.version.get() {
            req = req.header("mcp-protocol-version", *version);
        }
        if let Some(session) = self.session.lock().unwrap().clone() {
            req = req.header("mcp-session-id", session);
        }
        let mut response = req.send().await.map_err(reqwest::Error::without_url)?;
        let status = response.status();
        ensure!(status.is_success(), "MCP HTTP request failed ({status})");
        if msg["method"] == "initialize"
            && let Some(value) = response.headers().get("mcp-session-id")
        {
            ensure!(
                !value.is_empty() && value.len() <= 1024 && value.as_bytes().iter().all(|b| (0x21..=0x7e).contains(b)),
                "invalid MCP session ID"
            );
            let mut session = value.clone();
            session.set_sensitive(true);
            *self.session.lock().unwrap() = Some(session);
        }
        let Some(id) = id else {
            ensure!(status == StatusCode::ACCEPTED, "MCP HTTP notification was not accepted");
            return Ok(Value::Null);
        };
        let media = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        let media = media.split(';').next().unwrap_or("").trim();
        let streaming = media.eq_ignore_ascii_case("text/event-stream");
        ensure!(streaming || media.eq_ignore_ascii_case("application/json"), "unexpected MCP HTTP response type");
        let mut parser = Parser::default();
        let mut body = Vec::new();
        let mut size = 0;
        while let Some(chunk) = response.chunk().await.map_err(reqwest::Error::without_url)? {
            size += chunk.len();
            ensure!(size <= MAX_RESPONSE, "MCP HTTP response too large");
            if streaming {
                for event in parser.push(&chunk) {
                    if !matches!(event.event.as_str(), "" | "message") {
                        continue;
                    }
                    let Ok(reply) = serde_json::from_str::<Value>(&event.data) else { continue };
                    if reply["id"].as_u64() == Some(id) && reply.get("method").is_none() {
                        return result(reply, id);
                    }
                }
            } else {
                body.extend_from_slice(&chunk);
            }
        }
        ensure!(!streaming, "MCP stream ended without a reply");
        result(serde_json::from_slice(&body)?, id)
    }
}

pub(super) fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(10))
}

fn result(mut reply: Value, id: u64) -> Result<Value> {
    ensure!(reply["jsonrpc"] == "2.0" && reply["id"].as_u64() == Some(id), "invalid MCP HTTP reply");
    if reply.get("error").is_some() {
        bail!("MCP server returned a JSON-RPC error ({})", reply["error"]["code"].as_i64().unwrap_or(-32603));
    }
    reply.as_object_mut().and_then(|obj| obj.remove("result")).ok_or_else(|| anyhow::anyhow!("missing MCP result"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, http::HeaderMap, response::IntoResponse, routing::post};
    use serde_json::json;
    use std::{fs, sync::Arc};

    #[tokio::test]
    async fn streamable_http_uses_the_broker_and_preserves_session_headers() {
        let temp = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap()).parse().unwrap();
        let methods = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/mcp",
                post(async |State(methods): State<Arc<Mutex<Vec<String>>>>, headers: HeaderMap, Json(msg): Json<Value>| {
                    let method = msg["method"].as_str().unwrap();
                    methods.lock().unwrap().push(method.into());
                    match method {
                        "initialize" => (
                            [("mcp-session-id", "fixture-id")],
                            Json(json!({
                                "jsonrpc":"2.0","id":msg["id"],"result":{"protocolVersion":"2025-03-26"}
                            })),
                        )
                            .into_response(),
                        _ => {
                            assert_eq!(headers["mcp-session-id"], "fixture-id");
                            assert_eq!(headers["mcp-protocol-version"], "2025-03-26");
                            match method {
                                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                                "tools/list" => {
                                    let unrelated = json!({"jsonrpc":"2.0","id":999,"result":{}});
                                    let reply = json!({"jsonrpc":"2.0","id":msg["id"],"result":{"tools":[{"name":"echo"}]}});
                                    ([(CONTENT_TYPE, "text/event-stream")], format!("data: {unrelated}\n\ndata: {reply}\n\n"))
                                        .into_response()
                                }
                                _ => StatusCode::BAD_REQUEST.into_response(),
                            }
                        }
                    }
                }),
            )
            .with_state(methods.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let network = temp.path().join("network");
        let http =
            crate::network::http_client_at(builder(), "mcp:fixture", Some("test-session"), Destinations::ConfiguredService, &network)
                .await
                .unwrap();
        let transport = Transport::with_client(url, http);
        let limit = Duration::from_secs(2);
        let initialized = transport.post(&json!({"method":"initialize","id":1}), Some(1), limit).await.unwrap();
        transport.negotiate(&initialized).unwrap();
        transport.post(&json!({"method":"notifications/initialized"}), None, limit).await.unwrap();
        let listed = transport.post(&json!({"method":"tools/list","id":2}), Some(2), limit).await.unwrap();
        assert_eq!(listed["tools"][0]["name"], "echo");
        crate::snapshot::atomic_write(&network.join("rules.json"), br#"{"offline":true}"#, Some(0o600)).unwrap();
        let error = transport.post(&json!({"method":"tools/list","id":3}), Some(3), limit).await.unwrap_err();
        assert!(error.to_string().contains("403 Forbidden"), "{error:#}");
        assert_eq!(*methods.lock().unwrap(), ["initialize", "notifications/initialized", "tools/list"]);
        let audit = fs::read_to_string(network.join("connections.jsonl")).unwrap();
        assert!(audit.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()).any(|row| row["verdict"] == "offline"
            && row["origin"]["tool"] == "mcp:fixture"
            && row["origin"]["session"] == "test-session"));
        server.abort();
    }
}
