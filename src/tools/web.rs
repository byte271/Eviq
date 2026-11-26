//! `fetch`: read a web page or raw file the user or task points to. Network access is an effect
//! the policy gates per host; nothing is fetched unless the model asks and the policy allows it.

use std::fmt::Write as _;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Result, bail};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, args, clip, spec, str_arg};
use crate::message::ToolSpec;

const MAX_BYTES: usize = 4 << 20;
const MAX_CHARS: usize = 40_000;

pub struct Fetch;

#[derive(Deserialize)]
struct FetchArgs {
    url: String,
}

pub fn host(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
}

impl Tool for Fetch {
    fn spec(&self) -> ToolSpec {
        spec(
            "fetch",
            "HTTP GET a URL (documentation, an issue, a raw file) and return it as text; HTML is \
             converted to readable text with links kept as `text (url)`. Long pages are clipped.",
            json!({"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]}),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        format!("fetch {}", str_arg(input, "url"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: FetchArgs = args(input)?;
            let url = reqwest::Url::parse(&a.url)?;
            if !matches!(url.scheme(), "http" | "https") {
                bail!("only http and https URLs can be fetched");
            }
            let client = client_for(&url).await?;
            let get = async {
                let resp = client.get(url.clone()).send().await?;
                let status = resp.status();
                if status.is_redirection() {
                    let to = resp.headers().get("location").and_then(|v| v.to_str().ok()).and_then(|l| url.join(l).ok());
                    return anyhow::Ok((status, String::new(), to.map(|t| t.to_string()).unwrap_or_default().into_bytes()));
                }
                let kind = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                let mut body = Vec::new();
                let mut stream = resp.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    body.extend_from_slice(&chunk?);
                    if body.len() >= MAX_BYTES {
                        break;
                    }
                }
                anyhow::Ok((status, kind, body))
            };
            let (status, kind, body) = tokio::select! {
                r = get => r?,
                _ = cx.cancel.fired() => bail!("cancelled"),
            };
            if status.is_redirection() {
                let to = String::from_utf8_lossy(&body).into_owned();
                // Each hop is a separate call, so the policy approves every host it reaches.
                return Ok(Outcome::ok(
                    format!("[{status}] {url} redirects to {to}. Fetch that URL to follow it."),
                    format!("fetch {url} → {} redirect", status.as_u16()),
                ));
            }
            if super::is_binary(&body) {
                bail!("{url} returned binary content ({kind}, {} bytes)", body.len());
            }
            let raw = String::from_utf8_lossy(&body);
            let text = if kind.contains("html") || raw.trim_start().starts_with('<') { html_to_text(&raw, &url) } else { raw.into_owned() };
            let lines = text.lines().count();
            Ok(Outcome {
                content: format!("[{status} {kind}]\n{}", clip(&text, MAX_CHARS)),
                summary: format!("fetch {url} → {} ({lines} lines)", status.as_u16()),
                error: !status.is_success(),
                diff: None,
                image: None,
            })
        })
    }
}

/// `web_search`, available when a search service is configured through the environment:
/// `BRAVE_API_KEY`, `TAVILY_API_KEY`, or `SEARXNG_URL` for a SearXNG instance you run.
pub struct WebSearch {
    backend: Backend,
}

enum Backend {
    Brave(String),
    Tavily(String),
    Searxng(String),
}

impl WebSearch {
    pub fn from_env() -> Option<Self> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let backend = if let Some(k) = env("BRAVE_API_KEY") {
            Backend::Brave(k)
        } else if let Some(k) = env("TAVILY_API_KEY") {
            Backend::Tavily(k)
        } else {
            Backend::Searxng(env("SEARXNG_URL")?.trim_end_matches('/').to_string())
        };
        Some(Self { backend })
    }

    pub fn service(&self) -> &'static str {
        match self.backend {
            Backend::Brave(_) => "Brave Search",
            Backend::Tavily(_) => "Tavily",
            Backend::Searxng(_) => "SearXNG",
        }
    }
}

#[derive(Deserialize)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

impl Tool for WebSearch {
    fn spec(&self) -> ToolSpec {
        spec(
            "web_search",
            "Search the web and return titles, URLs and snippets. Use it for documentation, error messages and \
             current facts you cannot find in the workspace; then `fetch` the pages worth reading.",
            json!({
                "type": "object",
                "properties": {"query": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 10}},
                "required": ["query"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        format!("web_search {}", str_arg(input, "query"))
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: SearchArgs = args(input)?;
            let n = a.limit.unwrap_or(5).clamp(1, 10);
            let http = reqwest::Client::builder()
                .user_agent(concat!("eviq/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(20))
                .build()?;
            let with = |base: &str, pairs: &[(&str, &str)]| -> Result<reqwest::Url> {
                let mut u = reqwest::Url::parse(base)?;
                u.query_pairs_mut().extend_pairs(pairs);
                Ok(u)
            };
            let req = match &self.backend {
                Backend::Brave(key) => http
                    .get(with("https://api.search.brave.com/res/v1/web/search", &[("q", &a.query), ("count", &n.to_string())])?)
                    .header("X-Subscription-Token", key),
                Backend::Tavily(key) => {
                    http.post("https://api.tavily.com/search").json(&json!({"api_key": key, "query": a.query, "max_results": n}))
                }
                Backend::Searxng(base) => http.get(with(&format!("{base}/search"), &[("q", &a.query), ("format", "json")])?),
            };
            let resp = tokio::select! {
                r = req.send() => r?,
                _ = cx.cancel.fired() => bail!("cancelled"),
            };
            let status = resp.status();
            if !status.is_success() {
                bail!("{} answered {status}", self.service());
            }
            let v: Value = resp.json().await?;
            let items = match &self.backend {
                Backend::Brave(_) => v.pointer("/web/results"),
                Backend::Tavily(_) | Backend::Searxng(_) => v.get("results"),
            };
            let mut out = String::new();
            for (i, r) in items.and_then(Value::as_array).into_iter().flatten().take(n).enumerate() {
                let field = |k: &[&str]| k.iter().find_map(|k| r.get(*k).and_then(Value::as_str)).unwrap_or("").trim();
                let _ = writeln!(
                    out,
                    "{}. {} — {}\n   {}",
                    i + 1,
                    field(&["title"]),
                    field(&["url"]),
                    field(&["description", "content", "snippet"])
                );
            }
            let count = out.lines().filter(|l| !l.starts_with(' ')).count();
            if out.is_empty() {
                out = format!("No results for {:?}.", a.query);
            }
            Ok(Outcome::ok(out, format!("web_search {:?} → {count} results", a.query)))
        })
    }
}

/// A client for one fetch that never follows redirects and refuses loopback, private, link-local
/// and metadata addresses. Without a proxy the host is resolved here and the connection pinned to
/// that address, so DNS cannot change the answer between the check and the request.
async fn client_for(url: &reqwest::Url) -> Result<reqwest::Client> {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']).to_string();
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("eviq/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none());
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        bail!("refusing to fetch {host}: it is this machine");
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if !public(ip) {
            bail!("refusing to fetch {ip}: not a public address");
        }
    } else if !proxied() {
        let port = url.port_or_known_default().unwrap_or(443);
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port)).await?.collect();
        if let Some(bad) = addrs.iter().find(|a| !public(a.ip())) {
            bail!("refusing to fetch {host}: it resolves to {}, not a public address", bad.ip());
        }
        if let Some(first) = addrs.first() {
            builder = builder.resolve(&host, *first);
        }
    }
    Ok(builder.build()?)
}

fn proxied() -> bool {
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"].iter().any(|v| std::env::var_os(v).is_some())
}

/// Whether `ip` is reachable on the public internet rather than this machine or its networks.
fn public(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b)))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public(std::net::IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80)
        }
    }
}

fn html_to_text(html: &str, base: &reqwest::Url) -> String {
    static DROP: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        let mut v: Vec<Regex> = ["script", "style", "noscript", "svg", "head", "nav", "footer"]
            .iter()
            .map(|t| Regex::new(&format!(r"(?is)<{t}\b.*?</{t}\s*>")).unwrap())
            .collect();
        v.push(Regex::new(r"(?s)<!--.*?-->").unwrap());
        v
    });
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<a\b[^>]*?href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a\s*>"#).unwrap());
    static BLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<(br|/p|/div|/ul|/ol|/tr|/h[1-6]|/pre|/blockquote|hr)\b[^>]*>").unwrap());
    static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<li\b[^>]*>").unwrap());
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<h([1-6])\b[^>]*>").unwrap());
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").unwrap());
    static BLANK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[ \t]*(\n[ \t]*)+").unwrap());
    let s = DROP.iter().fold(html.to_string(), |s, re| re.replace_all(&s, "").into_owned());
    let s = LINK.replace_all(&s, |c: &regex::Captures| {
        let label = TAG.replace_all(&c[2], "").trim().to_string();
        match base.join(&c[1]) {
            Ok(u) if !label.is_empty() && !c[1].starts_with('#') => format!("{label} ({u})"),
            _ => label,
        }
    });
    let s = HEAD.replace_all(&s, |c: &regex::Captures| format!("\n\n{} ", "#".repeat(c[1].parse().unwrap_or(1))));
    let s = ITEM.replace_all(&s, "\n- ");
    let s = BLOCK.replace_all(&s, "\n");
    let s = TAG.replace_all(&s, "");
    let s = decode(&s);
    let lines: Vec<String> = s.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    static HASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(#+)\s*\n+\s*").unwrap());
    let joined = lines.join("\n");
    let s = BLANK.replace_all(joined.trim(), "\n\n");
    HASHES.replace_all(&s, "$1 ").into_owned()
}

fn decode(s: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);").unwrap());
    ENTITY
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            let ch = if let Some(hex) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = e.strip_prefix('#') {
                dec.parse().ok().and_then(char::from_u32)
            } else {
                match e {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "hellip" => Some('…'),
                    _ => None,
                }
            };
            ch.map_or_else(|| c[0].to_string(), String::from)
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn searxng_results_are_listed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("GET /search?q=rust+lifetimes&format=json"));
            let body = r#"{"results":[{"title":"Lifetimes","url":"https://doc.rust-lang.org/book/ch10-03.html","content":"Validating references"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let search = WebSearch { backend: Backend::Searxng(base) };
        let dir = tempfile::tempdir().unwrap();
        let o = search.run(json!({"query": "rust lifetimes"}), &crate::tools::test_ctx(dir.path())).await.unwrap();
        assert!(o.content.starts_with("1. Lifetimes — https://doc.rust-lang.org/book/ch10-03.html"), "{}", o.content);
        assert!(o.content.contains("Validating references"));
    }

    #[test]
    fn only_public_addresses_are_fetched() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["93.184.216.34", "2606:4700::1111", "8.8.8.8"] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn local_hosts_are_refused_before_connecting() {
        for url in ["http://localhost:8080/", "http://127.0.0.1/", "http://[::1]/", "http://169.254.169.254/latest/meta-data/"] {
            let e = client_for(&reqwest::Url::parse(url).unwrap()).await.unwrap_err().to_string();
            assert!(e.starts_with("refusing"), "{url}: {e}");
        }
    }

    #[test]
    fn html_becomes_readable_text() {
        let base = reqwest::Url::parse("https://docs.example.com/guide/").unwrap();
        let html = "<html><head><title>x</title><style>p{}</style></head><body><nav>menu</nav>\
                    <h2>\n  Install</h2><p>Run <code>make</code> &amp; see <a href=\"../api\">the API</a>.</p>\
                    <ul><li>one</li><li>two</li></ul><script>alert(1)</script></body></html>";
        assert_eq!(html_to_text(html, &base), "## Install\nRun make & see the API (https://docs.example.com/api).\n\n- one\n- two");
    }
}
