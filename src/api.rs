//! Eviq's local API broker. It listens only on loopback, authenticates clients with a local
//! virtual key, and routes native provider protocol requests to credentials already stored by
//! `eviq login`/`eviq setup`. Upstream keys are used only to build upstream requests and are never
//! logged.

use std::collections::BTreeSet;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde_json::{Value, json};

use crate::config::{Config, PRESETS};

const DEFAULT_ADDR: &str = "127.0.0.1:8787";

#[derive(Clone)]
struct ApiState {
    http: reqwest::Client,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Auth {
    Key(String),
    ChatGpt,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    provider: String,
    model: String,
    base: String,
    auth: Auth,
}

fn api_path() -> Result<PathBuf> {
    Ok(crate::config::config_dir().context("no config directory")?.join("api.toml"))
}

fn read_key() -> Option<String> {
    let text = fs::read_to_string(api_path().ok()?).ok()?;
    text.parse::<toml::Table>().ok()?.get("key")?.as_str().filter(|k| k.starts_with("eviq-local-")).map(str::to_string)
}

fn new_key() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS randomness");
    format!("eviq-local-{}", B64.encode(bytes))
}

fn write_key(key: &str) -> Result<()> {
    let path = api_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut table = toml::Table::new();
    table.insert("key".into(), key.into());
    crate::setup::write_private(&path, &toml::to_string(&table)?)
}

pub fn ensure_key() -> Result<(String, bool)> {
    if let Some(key) = read_key() {
        return Ok((key, false));
    }
    let key = new_key();
    write_key(&key)?;
    Ok((key, true))
}

pub fn rotate_key() -> Result<String> {
    let key = new_key();
    write_key(&key)?;
    Ok(key)
}

fn secret_matches(got: &str, expected: &str) -> bool {
    got.len() == expected.len() && got.bytes().zip(expected.bytes()).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}

fn authorized(headers: &HeaderMap, expected: &str) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|value| value.get(..7).is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer ")).then(|| &value[7..]))
        .is_some_and(|token| secret_matches(token, expected));
    let anthropic_key = headers.get("x-api-key").and_then(|v| v.to_str().ok()).is_some_and(|token| secret_matches(token, expected));
    bearer || anthropic_key
}

fn authorized_request(headers: &HeaderMap) -> bool {
    read_key().is_some_and(|expected| authorized(headers, &expected))
}

async fn require_key(headers: HeaderMap, request: Request, next: Next) -> Response {
    if !authorized_request(&headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or invalid Eviq API key; run `eviq api key`");
    }
    next.run(request).await
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"error": {"message": message.into(), "type": "eviq_api_error"}}))).into_response()
}

fn provider_base(provider: &str, cfg: &Config) -> Option<String> {
    let custom = (cfg.provider.as_deref() == Some(provider)).then(|| cfg.base_url.clone()).flatten();
    match provider {
        "anthropic" => Some(custom.unwrap_or_else(|| "https://api.anthropic.com".into())),
        "openai" => Some(custom.unwrap_or_else(|| "https://api.openai.com/v1".into())),
        "chatgpt" => Some(crate::chatgpt::API.into()),
        id => PRESETS.iter().find(|p| p.0 == id).map(|(_, base, _)| custom.unwrap_or_else(|| (*base).into())),
    }
}

fn stored_env_key(provider: &str, cfg: &Config) -> Option<String> {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    if cfg.provider.as_deref() == Some(provider)
        && let Some(key) = env("EVIQ_API_KEY").or_else(|| cfg.api_key_env.as_deref().and_then(&env))
    {
        return Some(key);
    }
    match provider {
        "anthropic" => env("ANTHROPIC_API_KEY").or_else(|| crate::setup::stored_key("anthropic")),
        "openai" => env("OPENAI_API_KEY").or_else(|| crate::setup::stored_key("openai")),
        id => PRESETS.iter().find(|p| p.0 == id).and_then(|(_, _, var)| env(var)).or_else(|| crate::setup::stored_key(id)),
    }
}

fn resolve_target(model: &str, cfg: &Config) -> Result<Target> {
    let (provider, model) = if let Some(rest) = model.strip_prefix('@') {
        let Some((provider, model)) = rest.split_once('/') else { bail!("model route must be `@provider/model`") };
        if provider.is_empty() || model.is_empty() {
            bail!("model route must be `@provider/model`")
        }
        (provider.to_string(), model.to_string())
    } else {
        let stored = crate::setup::stored_key_providers();
        let stored_inference = if stored.len() == 1 { stored.first().cloned() } else { None };
        let provider = std::env::var("EVIQ_PROVIDER")
            .ok()
            .or_else(|| cfg.provider.clone())
            .or_else(|| std::env::var("ANTHROPIC_API_KEY").ok().map(|_| "anthropic".into()))
            .or_else(|| std::env::var("OPENAI_API_KEY").ok().map(|_| "openai".into()))
            .or_else(|| std::env::var("MODEL_API_KEY").ok().map(|_| "meta".into()))
            .or(stored_inference)
            .context("no default provider; use `@provider/model` or configure one with `eviq login`/`eviq setup`")?;
        (provider, model.to_string())
    };
    if provider == "chatgpt" {
        return Ok(Target { provider, model, base: crate::chatgpt::API.into(), auth: Auth::ChatGpt });
    }
    let base = provider_base(&provider, cfg).with_context(|| format!("unknown provider `{provider}`"))?;
    let auth = if let Some(key) = stored_env_key(&provider, cfg) {
        Auth::Key(key)
    } else if cfg.provider.as_deref() == Some(provider.as_str()) && cfg.base_url.is_some() {
        Auth::None
    } else {
        bail!("no stored {provider} credential; run `eviq login {provider}`")
    };
    Ok(Target { provider, model, base, auth })
}

async fn auth_headers(target: &Target, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder> {
    Ok(match &target.auth {
        Auth::Key(key) if target.provider == "anthropic" => req.header("x-api-key", key).header("anthropic-version", "2023-06-01"),
        Auth::Key(key) => req.bearer_auth(key),
        Auth::ChatGpt => req.bearer_auth(crate::chatgpt::access_token(&crate::provider::http()).await?),
        Auth::None => req,
    })
}

fn anthropic_url(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/v1") { format!("{base}/{path}") } else { format!("{base}/v1/{path}") }
}

fn upstream_response(upstream: reqwest::Response) -> Response {
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    if let Some(content_type) = upstream.headers().get(header::CONTENT_TYPE) {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder
        .body(Body::from_stream(upstream.bytes_stream()))
        .unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "could not stream upstream response"))
}

async fn proxy(State(state): State<ApiState>, path: &'static str, anthropic_protocol: bool, body: axum::body::Bytes) -> Response {
    let mut value: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("invalid JSON body: {e}")),
    };
    let Some(model) = value.get("model").and_then(Value::as_str).map(str::to_string) else {
        return error(StatusCode::BAD_REQUEST, "request body needs a string `model`");
    };
    let cfg = match Config::load() {
        Ok(cfg) => cfg,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not load Eviq config: {e:#}")),
    };
    let target = match resolve_target(&model, &cfg) {
        Ok(t) => t,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    let anthropic = target.provider == "anthropic";
    if anthropic && !anthropic_protocol {
        return error(StatusCode::BAD_REQUEST, "provider `anthropic` uses /v1/messages for its native protocol");
    }
    if target.provider == "chatgpt" && path != "responses" {
        return error(StatusCode::BAD_REQUEST, "provider `chatgpt` uses /v1/responses for its native protocol");
    }
    value["model"] = json!(target.model);
    let url = if anthropic_protocol && anthropic {
        anthropic_url(&target.base, "messages")
    } else {
        format!("{}/{path}", target.base.trim_end_matches('/'))
    };
    let req = state.http.post(url).header(header::CONTENT_TYPE, "application/json").json(&value);
    let req = match auth_headers(&target, req).await {
        Ok(req) => req,
        Err(e) => return error(StatusCode::UNAUTHORIZED, format!("{e:#}")),
    };
    match req.send().await {
        Ok(upstream) => upstream_response(upstream),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("upstream request failed: {e}")),
    }
}

async fn chat_completions(state: State<ApiState>, body: axum::body::Bytes) -> Response {
    proxy(state, "chat/completions", false, body).await
}

async fn responses(state: State<ApiState>, body: axum::body::Bytes) -> Response {
    proxy(state, "responses", false, body).await
}

async fn messages(state: State<ApiState>, body: axum::body::Bytes) -> Response {
    proxy(state, "messages", true, body).await
}

fn credential_providers(cfg: &Config) -> BTreeSet<String> {
    let mut providers = BTreeSet::new();
    if let Some(provider) = cfg.provider.as_deref() {
        providers.insert(provider.to_string());
    }
    if let Some(path) = crate::setup::keys_path()
        && let Ok(text) = fs::read_to_string(path)
        && let Ok(table) = text.parse::<toml::Table>()
    {
        providers.extend(table.keys().cloned());
    }
    for (id, _, var) in PRESETS {
        if std::env::var_os(var).is_some() {
            providers.insert((*id).into());
        }
    }
    if std::env::var_os("OPENAI_API_KEY").is_some() {
        providers.insert("openai".into());
    }
    if std::env::var_os("ANTHROPIC_API_KEY").is_some() {
        providers.insert("anthropic".into());
    }
    if crate::chatgpt::logged_in() {
        providers.insert("chatgpt".into());
    }
    providers
}

fn target_for_provider(provider: String, cfg: &Config) -> Option<Target> {
    let base = provider_base(&provider, cfg)?;
    let auth = if provider == "chatgpt" {
        Auth::ChatGpt
    } else if let Some(key) = stored_env_key(&provider, cfg) {
        Auth::Key(key)
    } else if cfg.provider.as_deref() == Some(provider.as_str()) && cfg.base_url.is_some() {
        Auth::None
    } else {
        return None;
    };
    Some(Target { provider, model: String::new(), base, auth })
}

async fn list_provider_models(state: ApiState, cfg: Config, provider: String) -> Vec<Value> {
    let Some(target) = target_for_provider(provider, &cfg) else { return Vec::new() };
    let result = if target.provider == "chatgpt" {
        crate::chatgpt::models(&state.http).await.map(|ids| ids.into_iter().map(|id| json!({"id": id})).collect::<Vec<_>>())
    } else {
        let url = if target.provider == "anthropic" {
            anthropic_url(&target.base, "models?limit=100")
        } else {
            format!("{}/models", target.base.trim_end_matches('/'))
        };
        let req = state.http.get(url);
        let req = match auth_headers(&target, req).await {
            Ok(req) => req,
            Err(_) => return Vec::new(),
        };
        async move {
            let v: Value = req.send().await?.error_for_status()?.json().await?;
            Ok(v["data"].as_array().into_iter().flatten().filter(|m| m["id"].is_string()).cloned().collect::<Vec<_>>())
        }
        .await
    };
    match result {
        Ok(models) => models
            .into_iter()
            .map(|mut model| {
                if let Some(id) = model["id"].as_str() {
                    model["id"] = json!(format!("@{}/{}", target.provider, id));
                }
                if model.get("object").is_none() {
                    model["object"] = json!("model");
                }
                if model.get("owned_by").is_none() {
                    model["owned_by"] = json!(target.provider);
                }
                model
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

async fn models(State(state): State<ApiState>) -> Response {
    let cfg = match Config::load() {
        Ok(cfg) => cfg,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not load Eviq config: {e:#}")),
    };
    let providers = credential_providers(&cfg);
    let lists = futures_util::future::join_all(
        providers
            .into_iter()
            .map(|p| tokio::time::timeout(std::time::Duration::from_secs(12), list_provider_models(state.clone(), cfg.clone(), p))),
    )
    .await;
    let data: Vec<Value> = lists.into_iter().filter_map(Result::ok).flatten().collect();
    Json(json!({"object": "list", "data": data})).into_response()
}

pub async fn serve(addr: Option<&str>) -> Result<()> {
    let addr: SocketAddr = addr.unwrap_or(DEFAULT_ADDR).parse().context("address must be IP:port, for example 127.0.0.1:8787")?;
    if !addr.ip().is_loopback() {
        bail!("Eviq API manages private credentials and only binds loopback addresses");
    }
    let (_, created) = ensure_key()?;
    let state = ApiState { http: crate::provider::http() };
    let app = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/responses", post(responses))
        .route("/v1/messages", post(messages))
        .layer(DefaultBodyLimit::max(128 * 1024 * 1024))
        .layer(middleware::from_fn(require_key))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))?;
    println!("Eviq API listening on http://{addr}");
    if created {
        println!("local API key created; print it with `eviq api key`");
    }
    println!("native endpoints: /v1/chat/completions, /v1/responses, /v1/messages; route models as @provider/model");
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn explicit_model_route_selects_provider_and_strips_prefix() {
        let _guard = ENV_LOCK.lock().unwrap();
        let cfg = Config::default();
        unsafe { std::env::set_var("MODEL_API_KEY", "test-key") };
        let target = resolve_target("@meta/muse-ember-1.1", &cfg).unwrap();
        unsafe { std::env::remove_var("MODEL_API_KEY") };
        assert_eq!(target.provider, "meta");
        assert_eq!(target.model, "muse-ember-1.1");
        assert_eq!(target.base, "https://api.meta.ai/v1");
    }

    #[test]
    fn explicit_gateway_route_preserves_slashes_inside_the_model_id() {
        let _guard = ENV_LOCK.lock().unwrap();
        let cfg = Config::default();
        unsafe { std::env::set_var("TOKENROUTER_API_KEY", "test-key") };
        let target = resolve_target("@tokenrouter/deepseek/deepseek-v4.1-flash-1017-free", &cfg).unwrap();
        unsafe { std::env::remove_var("TOKENROUTER_API_KEY") };
        assert_eq!(target.provider, "tokenrouter");
        assert_eq!(target.model, "deepseek/deepseek-v4.1-flash-1017-free");
        assert_eq!(target.base, "https://api.tokenrouter.com/v1");
    }

    #[test]
    fn unprefixed_openrouter_style_model_is_not_split_as_a_route() {
        let _guard = ENV_LOCK.lock().unwrap();
        let cfg = Config { provider: Some("meta".into()), ..Config::default() };
        unsafe { std::env::set_var("MODEL_API_KEY", "test-key") };
        let target = resolve_target("qwen/qwen3-coder", &cfg).unwrap();
        unsafe { std::env::remove_var("MODEL_API_KEY") };
        assert_eq!(target.provider, "meta");
        assert_eq!(target.model, "qwen/qwen3-coder");
    }

    #[test]
    fn configured_keyless_compatible_endpoint_can_be_proxied() {
        let cfg = Config { provider: Some("openai".into()), base_url: Some("http://localhost:11434/v1".into()), ..Config::default() };
        let target = resolve_target("@openai/hermes3:8b", &cfg).unwrap();
        assert_eq!(target.auth, Auth::None);
        assert_eq!(target.base, "http://localhost:11434/v1");
    }

    #[test]
    fn invalid_explicit_route_is_rejected() {
        assert!(resolve_target("@meta", &Config::default()).is_err());
        assert!(resolve_target("@meta/", &Config::default()).is_err());
    }

    #[test]
    fn anthropic_paths_work_for_root_and_v1_bases() {
        assert_eq!(anthropic_url("https://api.anthropic.com", "messages"), "https://api.anthropic.com/v1/messages");
        assert_eq!(anthropic_url("http://proxy.test/v1/", "messages"), "http://proxy.test/v1/messages");
    }

    #[test]
    fn local_key_auth_requires_the_exact_bearer_token() {
        let mut headers = HeaderMap::new();
        assert!(!authorized(&headers, "expected"));
        headers.insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
        assert!(!authorized(&headers, "expected"));
        headers.insert(header::AUTHORIZATION, "Bearer expected".parse().unwrap());
        assert!(authorized(&headers, "expected"));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "expected".parse().unwrap());
        assert!(authorized(&headers, "expected"));
    }

    #[tokio::test]
    async fn broker_refuses_non_loopback_binding() {
        assert!(serve(Some("0.0.0.0:8787")).await.is_err());
    }
}
