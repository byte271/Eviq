//! Sign in with ChatGPT: lets a ChatGPT Plus or Pro plan pay for Eviq's requests, through
//! OpenAI's documented flow for open-source clients (developers.openai.com/siwc). Tokens stay in
//! `chatgpt.json` in the config directory (owner-only) and go only to auth.openai.com and the
//! Responses API.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ISSUER: &str = "https://auth.openai.com";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const API: &str = "https://api.openai.com/v1";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const CALLBACK_IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
struct Creds {
    client_id: String,
    subject: String,
    email: String,
    id_token: String,
    access_token: String,
    refresh_token: String,
    expires_at: u64,
}

/// Opens the browser for sign-in and consent, then saves the account's tokens. Returns its email.
pub async fn login(http: &reqwest::Client) -> Result<String> {
    let host = host_id()?;
    let previous = load().ok();
    let listener = match tokio::net::TcpListener::bind("127.0.0.1:1455").await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind("127.0.0.1:0").await?,
    };
    let redirect = format!("http://127.0.0.1:{}/auth/callback", listener.local_addr()?.port());
    let (state, nonce, verifier) = (random(), random(), random());
    let challenge = B64.encode(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()));
    let mut url = Url::parse(&format!("{ISSUER}/api/accounts/authorize"))?;
    {
        let mut q = url.query_pairs_mut();
        match &previous {
            Some(p) => q.append_pair("client_id", &p.client_id).append_pair("id_token_hint", &p.id_token),
            None => q.append_pair("client_id", "dynamic_agent_client").append_pair("agent_name_hint", "Eviq"),
        };
        q.append_pair("ext_agent_host_id", &host)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair("scope", &format!("openid profile email offline_access resource.invoke {PLAN_SCOPE}"))
            .append_pair("resource", API)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
    }
    println!("Continue with ChatGPT in your browser. If it does not open, visit:\n\n  {url}\n");
    open_browser(url.as_str());
    let back = callback(&listener, &state, LOGIN_TIMEOUT).await?;
    let param = |k: &str| back.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
    if let Some(e) = param("error") {
        bail!("sign-in was not completed: {e}");
    }
    let client_id = match (param("client_id"), &previous) {
        (Some(id), Some(p)) if id != p.client_id => bail!("sign-in returned a different client registration"),
        (Some(id), _) => id,
        (None, Some(p)) => p.client_id.clone(),
        (None, None) => bail!("sign-in did not register Eviq; try again"),
    };
    let code = param("code").context("sign-in returned no code")?;
    let tokens = token(
        http,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", &code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", API),
        ],
    )
    .await?;
    let id_token = tokens["id_token"].as_str().context("no ID token in the token response")?;
    let claims = verify_id_token(http, id_token, &client_id, &nonce).await?;
    if previous.as_ref().is_some_and(|p| claims["sub"] != p.subject.as_str()) {
        bail!("signed in to a different account than the saved one; run `eviq logout` first");
    }
    let mut creds = Creds {
        client_id,
        subject: claims["sub"].as_str().unwrap_or_default().into(),
        email: claims["email"].as_str().unwrap_or_default().into(),
        id_token: id_token.into(),
        access_token: String::new(),
        refresh_token: String::new(),
        expires_at: 0,
    };
    apply(&mut creds, &tokens)?;
    save(&creds)?;
    Ok(creds.email)
}

/// A current access token, refreshed when it is about to expire.
pub async fn access_token(http: &reqwest::Client) -> Result<String> {
    // Refresh tokens rotate: two concurrent refreshes would invalidate each other.
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _held = LOCK.lock().await;
    let mut creds = load()?;
    if creds.expires_at > now() + 60 {
        return Ok(creds.access_token);
    }
    let tokens = token(
        http,
        &[("grant_type", "refresh_token"), ("client_id", &creds.client_id), ("refresh_token", &creds.refresh_token), ("resource", API)],
    )
    .await
    .context("ChatGPT sign-in expired; run `eviq login`")?;
    apply(&mut creds, &tokens)?;
    save(&creds)?;
    Ok(creds.access_token)
}

/// Revokes the saved session at OpenAI and deletes it locally.
pub async fn logout(http: &reqwest::Client) -> Result<()> {
    let creds = load()?;
    let config: Value = http.get(format!("{ISSUER}/.well-known/openid-configuration")).send().await?.json().await?;
    if let Some(revoke) = config["revocation_endpoint"].as_str() {
        let body = form(&[("token", &creds.refresh_token), ("token_type_hint", "refresh_token"), ("client_id", &creds.client_id)]);
        let r = http.post(revoke).header("content-type", "application/x-www-form-urlencoded").body(body).send().await?;
        if !r.status().is_success() {
            bail!("OpenAI did not revoke the session (HTTP {}); it is still saved", r.status().as_u16());
        }
    }
    std::fs::remove_file(path()?)?;
    Ok(())
}

/// Model slugs this account may use, in the server's order.
pub async fn models(http: &reqwest::Client) -> Result<Vec<String>> {
    let v: Value =
        http.get(format!("{API}/models")).bearer_auth(access_token(http).await?).send().await?.error_for_status()?.json().await?;
    Ok(v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| m["slug"].as_str().map(str::to_string))
        .collect())
}

fn apply(creds: &mut Creds, tokens: &Value) -> Result<()> {
    let scopes = tokens["scope"].as_str().unwrap_or_default();
    if !scopes.split(' ').any(|s| s == PLAN_SCOPE) {
        bail!("ChatGPT plan usage was not granted; sign in again and allow Eviq to use your plan");
    }
    creds.access_token = tokens["access_token"].as_str().context("no access token")?.into();
    if let Some(r) = tokens["refresh_token"].as_str() {
        creds.refresh_token = r.into();
    }
    creds.expires_at = now() + tokens["expires_in"].as_u64().unwrap_or(3600);
    Ok(())
}

async fn token(http: &reqwest::Client, fields: &[(&str, &str)]) -> Result<Value> {
    let r = http.post(TOKEN).header("content-type", "application/x-www-form-urlencoded").body(form(fields)).send().await?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("token request failed: {}", v["error"].as_str().unwrap_or(status.as_str()));
    }
    Ok(v)
}

pub(crate) fn form(fields: &[(&str, &str)]) -> String {
    let mut u = Url::parse("x:").unwrap();
    u.query_pairs_mut().extend_pairs(fields);
    u.query().unwrap_or_default().to_string()
}

/// Checks the ID token's RS256 signature against OpenAI's published keys, then its issuer,
/// audience, expiry and nonce. Returns its claims.
async fn verify_id_token(http: &reqwest::Client, jwt: &str, client_id: &str, nonce: &str) -> Result<Value> {
    let parts: Vec<&str> = jwt.split('.').collect();
    let [head, body, sig] = parts[..] else { bail!("malformed ID token") };
    let decode = |s: &str| -> Result<Value> { Ok(serde_json::from_slice(&B64.decode(s)?)?) };
    let header = decode(head)?;
    let claims = decode(body)?;
    if header["alg"] != "RS256" {
        bail!("unexpected ID token algorithm");
    }
    let config: Value = http.get(format!("{ISSUER}/.well-known/openid-configuration")).send().await?.json().await?;
    let jwks: Value = http.get(config["jwks_uri"].as_str().context("no jwks_uri")?).send().await?.json().await?;
    let key = jwks["keys"].as_array().into_iter().flatten().find(|k| k["kid"] == header["kid"]).context("ID token key not published")?;
    let part = |k: &str| -> Result<Vec<u8>> { Ok(B64.decode(key[k].as_str().context("bad key")?)?) };
    ring::signature::RsaPublicKeyComponents { n: part("n")?, e: part("e")? }
        .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, format!("{head}.{body}").as_bytes(), &B64.decode(sig)?)
        .map_err(|_| anyhow::anyhow!("ID token signature is invalid"))?;
    let aud_ok = claims["aud"] == client_id || claims["aud"].as_array().is_some_and(|a| a.iter().any(|x| x == client_id));
    if claims["iss"] != ISSUER || !aud_ok || claims["nonce"] != nonce || claims["exp"].as_u64().unwrap_or(0) <= now() {
        bail!("ID token failed validation");
    }
    Ok(claims)
}

/// Waits for the browser's redirect to the loopback listener and answers it.
pub(crate) async fn callback(listener: &tokio::net::TcpListener, state: &str, limit: Duration) -> Result<Url> {
    tokio::time::timeout(limit, async {
        loop {
            let (mut sock, _) = listener.accept().await?;
            if let Ok(Ok(Some(url))) = tokio::time::timeout(CALLBACK_IO_TIMEOUT, receive_callback(&mut sock, state)).await {
                return Ok(url);
            }
        }
    })
    .await
    .context("Timed out waiting for ChatGPT sign-in; run `eviq login` to try again")?
}

async fn receive_callback(sock: &mut tokio::net::TcpStream, state: &str) -> std::io::Result<Option<Url>> {
    let mut buf = [0; 8192];
    let mut len = 0;
    let url = loop {
        let n = sock.read(&mut buf[len..]).await?;
        if n == 0 {
            return Ok(None);
        }
        len += n;
        if let Some(end) = buf[..len].iter().position(|b| *b == b'\n') {
            let url = std::str::from_utf8(&buf[..end])
                .ok()
                .and_then(|line| line.strip_prefix("GET "))
                .and_then(|line| line.split_once(' '))
                .filter(|(target, _)| target.starts_with("/auth/callback?"))
                .and_then(|(target, _)| Url::parse(&format!("http://127.0.0.1{target}")).ok())
                .filter(|url| url.path() == "/auth/callback")
                .filter(|url| {
                    let mut states = url.query_pairs().filter(|(name, _)| name == "state");
                    states.next().is_some_and(|(_, value)| value == state) && states.next().is_none()
                });
            break url;
        }
    };
    if url.is_some() {
        let page = "Eviq received the sign-in response. Return to your terminal.";
        let _ = sock
            .write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len())
                    .as_bytes(),
            )
            .await;
    } else {
        let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    }
    Ok(url)
}

pub(crate) fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(opener).arg(url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

/// This installation's stable host id, kept across sign-outs as the flow requires.
fn host_id() -> Result<String> {
    let path = crate::config::config_dir().context("no config directory")?.join("chatgpt-host");
    if let Ok(id) = std::fs::read_to_string(&path) {
        return Ok(id.trim().to_string());
    }
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("OS randomness");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let id = format!("urn:uuid:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, &id)?;
    Ok(id)
}

fn random() -> String {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("OS randomness");
    B64.encode(b)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn path() -> Result<std::path::PathBuf> {
    Ok(crate::config::config_dir().context("no config directory")?.join("chatgpt.json"))
}

/// Whether a ChatGPT credential file exists. Its validity is checked only when tokens are used.
pub fn logged_in() -> bool {
    path().is_ok_and(|p| p.is_file())
}

fn load() -> Result<Creds> {
    let text = std::fs::read_to_string(path()?).context("not signed in to ChatGPT; run `eviq login`")?;
    Ok(serde_json::from_str(&text)?)
}

/// Writes atomically, owner-only.
fn save(creds: &Creds) -> Result<()> {
    let path = path()?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("json.tmp");
    crate::setup::write_private(&tmp, &serde_json::to_string_pretty(creds)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callback_times_out_with_a_stalled_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _idle = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let err = callback(&listener, "fixture", Duration::from_millis(25)).await.unwrap_err();
        assert!(err.to_string().contains("Timed out waiting for ChatGPT sign-in"));
    }

    #[tokio::test]
    async fn callback_ignores_wrong_state_and_reads_split_request_lines() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let clients = async {
            let mut wrong = tokio::net::TcpStream::connect(addr).await.unwrap();
            wrong.write_all(b"GET /auth/callback?state=wrong HTTP/1.1\r\n\r\n").await.unwrap();
            let mut response = String::new();
            wrong.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 404"));

            let mut right = tokio::net::TcpStream::connect(addr).await.unwrap();
            right.write_all(b"GET /auth/callback?sta").await.unwrap();
            tokio::task::yield_now().await;
            right.write_all(b"te=fixture&code=example HTTP/1.1\r\n\r\n").await.unwrap();
        };
        let (back, ()) = tokio::join!(callback(&listener, "fixture", Duration::from_secs(5)), clients);
        assert!(back.unwrap().query_pairs().any(|(name, value)| name == "code" && value == "example"));
    }
}
