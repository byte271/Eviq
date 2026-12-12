use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::Url;
use reqwest::header::HeaderValue;
use serde::Deserialize;

use super::OAuthConfig;
use crate::network::{Destinations, http_client};

fn endpoint(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| anyhow::anyhow!("invalid MCP OAuth URL"))?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none(),
        "MCP OAuth URLs must use HTTPS without user info, queries or fragments"
    );
    Ok(url)
}

struct Registration<'a> {
    resource: Url,
    authorization: Url,
    token: Url,
    client_id: &'a str,
    scope: &'a str,
}

impl<'a> Registration<'a> {
    fn new(resource: &str, cfg: &'a OAuthConfig) -> Result<Self> {
        ensure!(!cfg.client_id.trim().is_empty(), "MCP OAuth client ID is empty");
        Ok(Self {
            resource: endpoint(resource)?,
            authorization: endpoint(&cfg.authorization_url)?,
            token: endpoint(&cfg.token_url)?,
            client_id: &cfg.client_id,
            scope: cfg.scope.as_deref().unwrap_or(""),
        })
    }

    fn path(&self, name: &str) -> Result<PathBuf> {
        let dir = crate::config::config_dir().context("no config directory")?.join("mcp-oauth");
        let mut hash = blake3::Hasher::new();
        for item in [name, self.resource.as_str(), self.authorization.as_str(), self.token.as_str(), self.client_id, self.scope] {
            hash.update(&(item.len() as u64).to_le_bytes());
            hash.update(item.as_bytes());
        }
        Ok(dir.join(hash.finalize().to_hex().as_str()))
    }

    fn authorization_url(&self, redirect: &str, state: &str, verifier: &str) -> Url {
        let mut url = self.authorization.clone();
        let challenge = B64.encode(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()));
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", self.client_id)
            .append_pair("redirect_uri", redirect)
            .append_pair("resource", self.resource.as_str())
            .append_pair("state", state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if !self.scope.is_empty() {
            url.query_pairs_mut().append_pair("scope", self.scope);
        }
        url
    }
}

fn random() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| anyhow::anyhow!("could not generate MCP OAuth randomness"))?;
    Ok(B64.encode(bytes))
}

fn bearer(token: &str) -> Result<HeaderValue> {
    ensure!(!token.is_empty() && !token.bytes().any(|b| b.is_ascii_whitespace()), "invalid MCP bearer token");
    let mut value = HeaderValue::from_str(&format!("Bearer {token}")).context("invalid MCP bearer token")?;
    value.set_sensitive(true);
    Ok(value)
}

pub(super) fn authorization(name: &str, resource: &str, cfg: &OAuthConfig) -> Result<HeaderValue> {
    let path = Registration::new(resource, cfg)?.path(name)?;
    let token = std::fs::read_to_string(path).context("MCP authorization not saved; run eviq mcp authorize")?;
    bearer(&token)
}

#[derive(Deserialize)]
struct Token {
    token_type: String,
    access_token: String,
}

pub(crate) async fn authorize(name: &str) -> Result<()> {
    let config = crate::config::Config::load()?;
    let cfg = config.mcp.get(name).context("unknown MCP server")?;
    let reg = Registration::new(
        cfg.url.as_deref().context("MCP OAuth requires a remote URL")?,
        cfg.oauth.as_ref().context("configure the MCP server's OAuth endpoints and client ID first")?,
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let redirect = format!("http://{}/auth/callback", listener.local_addr()?);
    let (state, verifier) = (random()?, random()?);
    let browser = reg.authorization_url(&redirect, &state, &verifier);
    println!("Continue MCP authorization in your browser.\nIf it does not open, visit: {browser}");
    crate::chatgpt::open_browser(browser.as_str());
    let callback = crate::chatgpt::callback(&listener, &state, Duration::from_secs(300))
        .await
        .map_err(|_| anyhow::anyhow!("MCP sign-in callback did not complete; run eviq mcp authorize again"))?;
    ensure!(!callback.query_pairs().any(|(key, _)| key == "error"), "MCP authorization was not completed");
    let code = code(&callback)?;
    let http = http_client(
        super::http::builder().timeout(Duration::from_secs(20)),
        &format!("mcp:{name}:oauth"),
        None,
        Destinations::ConfiguredService,
    )
    .await?;
    let form = crate::chatgpt::form(&[
        ("grant_type", "authorization_code"),
        ("client_id", reg.client_id),
        ("code", &code),
        ("redirect_uri", &redirect),
        ("code_verifier", &verifier),
        ("resource", reg.resource.as_str()),
    ]);
    let mut response = http
        .post(reg.token.clone())
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    ensure!(response.status().is_success(), "MCP token exchange failed ({})", response.status());
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(bytes.len() + chunk.len() <= 64 * 1024, "MCP token response is too large");
        bytes.extend_from_slice(&chunk);
    }
    let token: Token = serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid MCP token response"))?;
    ensure!(token.token_type.eq_ignore_ascii_case("bearer"), "unsupported MCP OAuth token type");
    bearer(&token.access_token)?;
    let path = reg.path(name)?;
    crate::snapshot::create_private_dir(path.parent().unwrap())?;
    crate::setup::write_private(&path, &token.access_token)?;
    println!("MCP authorization saved locally.");
    Ok(())
}

fn code(url: &Url) -> Result<String> {
    let mut values = url.query_pairs().filter(|(key, _)| key == "code").map(|(_, value)| value);
    let code = values.next().filter(|value| !value.is_empty()).context("MCP callback did not return a code")?;
    ensure!(values.next().is_none(), "MCP callback returned multiple codes");
    Ok(code.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s256_authorization_binds_resource_and_never_exposes_verifier() {
        let cfg = OAuthConfig {
            authorization_url: "https://auth.example.test/authorize".into(),
            token_url: "https://auth.example.test/token".into(),
            client_id: "fixture".into(),
            scope: Some("read".into()),
        };
        let reg = Registration::new("https://mcp.example.test/rpc", &cfg).unwrap();
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let redirect = "http://127.0.0.1:9312/auth/callback";
        let url = reg.authorization_url(redirect, "state", verifier);
        let query: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
        assert_eq!(query["code_challenge"], "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["resource"], "https://mcp.example.test/rpc");
        assert_eq!(query["redirect_uri"], redirect);
        assert!(!url.as_str().contains(verifier));
        assert!(code(&Url::parse(&format!("{redirect}?code=one&code=two")).unwrap()).is_err());
        assert!(Registration::new("http://127.0.0.1/rpc", &cfg).is_err());
    }
}
