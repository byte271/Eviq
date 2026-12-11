//! `fetch`: read a web page or raw file the user or task points to. Network access is an effect
//! the policy gates per host; nothing is fetched unless the model asks and the policy allows it.

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, args, clip, spec, str_arg};
use crate::message::ToolSpec;

const MAX_BYTES: usize = 4 << 20;
const MAX_CHARS: usize = 40_000;

#[cfg(target_os = "linux")]
type Client = crate::network::HttpClient;
#[cfg(not(target_os = "linux"))]
type Client = reqwest::Client;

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
            "HTTP GET a URL (documentation, an issue, a raw file) and return it as text. HTML pages come back \
             as Markdown (headings, lists, links, code blocks with their language, tables), keeping the main \
             content and dropping navigation, scripts and banners. Long pages are clipped.",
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
            let client = client_for_origin(&url, "fetch", Some(&cx.session_id)).await?;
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
            let html = kind.contains("html") || raw.trim_start().starts_with('<');
            let text = if html { crate::html::to_markdown(&raw, Some(&url), false) } else { raw.into_owned() };
            let lines = text.lines().count();
            Ok(Outcome {
                content: format!("[{status} {kind}]\n{}", clip(&text, MAX_CHARS)),
                summary: format!("fetch {url} → {} ({lines} lines)", status.as_u16()),
                error: !status.is_success(),
                diff: None,
                image: None,
                pictures: Vec::new(),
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
    #[cfg(test)]
    pub(crate) fn local_test_backend() -> Self {
        Self { backend: Backend::Searxng("http://localhost".into()) }
    }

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

    /// Raw search results, shared by the model-facing tool and install-time reputation research.
    pub(crate) async fn query(
        &self,
        query: &str,
        n: usize,
        cancel: &crate::cancel::Cancel,
        session: Option<&str>,
    ) -> Result<Vec<SearchResult>> {
        let builder = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(20)).redirect(reqwest::redirect::Policy::none());
        #[cfg(target_os = "linux")]
        let http = crate::network::http_client(builder, "web_search", session, crate::network::Destinations::ConfiguredService).await?;
        #[cfg(not(target_os = "linux"))]
        let http = {
            let _ = session;
            builder.build()?
        };
        let with = |base: &str, pairs: &[(&str, &str)]| -> Result<reqwest::Url> {
            let mut u = reqwest::Url::parse(base)?;
            u.query_pairs_mut().extend_pairs(pairs);
            Ok(u)
        };
        let req = match &self.backend {
            Backend::Brave(key) => http
                .get(with("https://api.search.brave.com/res/v1/web/search", &[("q", query), ("count", &n.to_string())])?)
                .header("X-Subscription-Token", key),
            Backend::Tavily(key) => {
                http.post("https://api.tavily.com/search").json(&json!({"api_key": key, "query": query, "max_results": n}))
            }
            Backend::Searxng(base) => http.get(with(&format!("{base}/search"), &[("q", query), ("format", "json")])?),
        };
        let resp = tokio::select! {
            r = req.send() => r?,
            _ = cancel.fired() => bail!("cancelled"),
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
        Ok(parse_results(items))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SearchResult {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) snippet: String,
}

fn parse_results(items: Option<&Value>) -> Vec<SearchResult> {
    items
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let field = |k: &[&str]| k.iter().find_map(|k| r.get(*k).and_then(Value::as_str)).unwrap_or("").trim().to_string();
            let url = field(&["url"]);
            (!url.is_empty()).then(|| SearchResult {
                title: field(&["title"]),
                url,
                snippet: field(&["description", "content", "snippet"]),
            })
        })
        .collect()
}

/// Stable enough for deduplication and citations: no fragments, no tracking parameters, no
/// trailing slash. It deliberately keeps real query parameters such as documentation versions.
fn canonical_url(raw: &str) -> String {
    let Ok(mut u) = reqwest::Url::parse(raw) else { return raw.trim().to_string() };
    u.set_fragment(None);
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| !k.starts_with("utm_") && !matches!(k.as_ref(), "fbclid" | "gclid" | "ref" | "source"))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    u.set_query(None);
    if !pairs.is_empty() {
        u.query_pairs_mut().extend_pairs(pairs);
    }
    let mut out = u.to_string();
    if out.ends_with('/') && u.path() != "/" {
        out.pop();
    }
    out
}

fn host_kind(host: &str) -> &'static str {
    let h = host.to_ascii_lowercase();
    if h.ends_with(".gov") || h.ends_with(".gov.uk") || h.ends_with(".gc.ca") {
        "government source"
    } else if h.ends_with(".edu") || h.ends_with(".ac.uk") {
        "academic institution"
    } else if h == "github.com" || h == "gitlab.com" {
        "code repository host"
    } else if h.contains("stackoverflow.com")
        || h.contains("stackexchange.com")
        || h.contains("reddit.com")
        || h.contains("news.ycombinator.com")
    {
        "community forum"
    } else if h.starts_with("docs.") || h.starts_with("doc.") || h.contains("developer.") || h.contains("learn.") {
        "documentation service"
    } else if h.contains("medium.com") || h.contains("substack.com") || h.contains("blog") {
        "blog or opinion source"
    } else {
        "web source; owner not established by static evidence"
    }
}

fn query_terms(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::to_ascii_lowercase)
        .filter(|w| {
            w.chars().count() >= 3 && !matches!(w.as_str(), "the" | "and" | "for" | "with" | "how" | "what" | "why" | "use" | "using")
        })
        .collect()
}

/// Selects short evidence passages by query-term coverage, then position. This intentionally
/// avoids an LLM summarization step: what the model receives is traceable page text.
fn evidence_passages(markdown: &str, query: &str, max: usize) -> Vec<String> {
    let terms = query_terms(query);
    let mut passages: Vec<(usize, usize, String)> = Vec::new();
    for (pos, part) in markdown.split("\n\n").enumerate() {
        let clean = part.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        if clean.len() < 40 || clean.starts_with('[') && clean.ends_with(')') {
            continue;
        }
        let lower = clean.to_ascii_lowercase();
        let hits = terms.iter().filter(|t| lower.contains(t.as_str())).count();
        if hits > 0 {
            passages.push((usize::MAX - hits, pos, clean.chars().take(700).collect()));
        }
    }
    passages.sort();
    passages.dedup_by(|a, b| a.2 == b.2);
    passages.into_iter().take(max).map(|(_, _, p)| p).collect()
}

async fn fetch_evidence(url: &str, query: &str, session: &str) -> Result<(usize, Vec<String>)> {
    let url = reqwest::Url::parse(url)?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("unsupported scheme");
    }
    let client = client_for_origin(&url, "web_search", Some(session)).await?;
    let resp = client.get(url.clone()).send().await?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    let kind = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk?);
        if body.len() >= 1 << 20 {
            break;
        }
    }
    if super::is_binary(&body) {
        bail!("binary content");
    }
    let raw = String::from_utf8_lossy(&body);
    let html = kind.contains("html") || raw.trim_start().starts_with('<');
    let text = if html { crate::html::to_markdown(&raw, Some(&url), false) } else { raw.into_owned() };
    let passages = evidence_passages(&text, query, 3);
    if passages.is_empty() {
        bail!("no passage matched the query");
    }
    Ok((text.len(), passages))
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
            "Research the web and return an evidence digest: deduplicated sources classified by type, with short \
             cited passages extracted from the strongest pages. Use it for documentation, error messages and current \
             facts you cannot find in the workspace. Treat community/blog evidence as a lead; `fetch` a page only \
             when the quoted passages lack needed surrounding context.",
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
            let mut results = self.query(&a.query, n, &cx.cancel, Some(&cx.session_id)).await?;
            let mut seen = std::collections::BTreeSet::new();
            results.retain(|r| seen.insert(canonical_url(&r.url)));
            results.truncate(n);
            if results.is_empty() {
                return Ok(Outcome::ok(format!("No results for {:?}.", a.query), format!("web_search {:?} → 0 results", a.query)));
            }

            // Fetch the strongest few pages in parallel and return evidence passages instead of
            // whole pages. This costs a few small requests up front but usually saves the much
            // larger token cost of the model opening irrelevant pages one by one.
            let fetch_count = results.len().min(3);
            let fetches = futures_util::future::join_all(results.iter().take(fetch_count).map(|r| {
                let url = r.url.clone();
                let query = a.query.clone();
                async move { (url.clone(), fetch_evidence(&url, &query, &cx.session_id).await) }
            }))
            .await;
            let mut evidence: std::collections::BTreeMap<String, Result<(usize, Vec<String>)>> = std::collections::BTreeMap::new();
            for (url, result) in fetches {
                evidence.insert(url, result);
            }

            let mut out = format!(
                "# Evidence digest for {:?}
",
                a.query
            );
            out.push_str("Use the quoted passages as evidence; fetch a source only when you need surrounding context. Community and blog sources are leads, not authority.
");
            for (i, r) in results.iter().enumerate() {
                let canonical = canonical_url(&r.url);
                let host = host(&r.url);
                let kind = host_kind(&host);
                let _ = writeln!(
                    out,
                    "
## [{}] {}
{}
Source type: {} ({})",
                    i + 1,
                    r.title,
                    canonical,
                    kind,
                    host
                );
                if !r.snippet.is_empty() {
                    let _ = writeln!(out, "Search snippet: {}", r.snippet.chars().take(350).collect::<String>());
                }
                match evidence.get(&r.url) {
                    Some(Ok((bytes, passages))) => {
                        let _ = writeln!(out, "Fetched evidence ({} bytes extracted):", bytes);
                        for passage in passages {
                            let _ = writeln!(out, "- {}", passage);
                        }
                    }
                    Some(Err(e)) if i < fetch_count => {
                        let _ = writeln!(out, "Fetch/evidence extraction unavailable: {e}");
                    }
                    _ => {}
                }
            }
            let count = results.len();
            Ok(Outcome::ok(out, format!("web_search {:?} → {count} results", a.query)))
        })
    }
}

/// A client for one fetch that never follows redirects and refuses loopback, private, link-local
/// and metadata addresses. On Linux the broker resolves and checks the actual destination; other
/// platforms resolve and pin locally without a proxy.
pub(crate) async fn client_for(url: &reqwest::Url) -> Result<Client> {
    client_for_origin(url, "skill_research", None).await
}

async fn client_for_origin(url: &reqwest::Url, tool: &str, session: Option<&str>) -> Result<Client> {
    let host = url.host_str().context("fetch URL has no host")?.trim_matches(['[', ']']);
    let builder = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(30)).redirect(reqwest::redirect::Policy::none());
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        bail!("refusing to fetch {host}: it is this machine");
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>()
        && !public(ip)
    {
        bail!("refusing to fetch {ip}: not a public address");
    }
    #[cfg(target_os = "linux")]
    {
        crate::network::http_client(builder, tool, session, crate::network::Destinations::PublicOnly).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (tool, session);
        let builder = if host.parse::<std::net::IpAddr>().is_err() {
            let port = url.port_or_known_default().unwrap_or(443);
            let addrs = tokio::net::lookup_host((host, port)).await.with_context(|| format!("resolving {host}"))?;
            builder.resolve_to_addrs(host, &public_addresses(host, addrs)?)
        } else {
            builder
        };
        Ok(builder.build()?)
    }
}

#[cfg(any(test, not(target_os = "linux")))]
fn public_addresses(host: &str, addresses: impl IntoIterator<Item = std::net::SocketAddr>) -> Result<Vec<std::net::SocketAddr>> {
    let addresses: Vec<_> = addresses.into_iter().collect();
    if addresses.is_empty() {
        bail!("refusing to fetch {host}: no addresses resolved");
    }
    if let Some(bad) = addresses.iter().find(|a| !public(a.ip())) {
        bail!("refusing to fetch {host}: it resolves to {}, not a public address", bad.ip());
    }
    Ok(addresses)
}

/// Whether `ip` is reachable on the public internet rather than this machine or its networks.
pub(crate) fn public(ip: std::net::IpAddr) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_pins_only_nonempty_public_dns_answers() {
        let host = "fixture.invalid";
        let public = "93.184.216.34:443".parse().unwrap();
        let local = "127.0.0.1:443".parse().unwrap();
        assert_eq!(public_addresses(host, [public]).unwrap(), [public]);
        assert!(public_addresses(host, []).unwrap_err().to_string().contains("no addresses resolved"));
        assert!(public_addresses(host, [public, local]).unwrap_err().to_string().contains("not a public address"));
    }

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
        assert!(o.content.starts_with("# Evidence digest for \"rust lifetimes\""), "{}", o.content);
        assert!(o.content.contains("https://doc.rust-lang.org/book/ch10-03.html"));
        assert!(o.content.contains("documentation service"));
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
            let e = client_for(&reqwest::Url::parse(url).unwrap()).await.err().unwrap().to_string();
            assert!(e.starts_with("refusing"), "{url}: {e}");
        }
    }

    #[test]
    fn html_becomes_markdown() {
        let base = reqwest::Url::parse("https://docs.example.com/").unwrap();
        let html = "<html><head><title>x</title><style>p{}</style></head><body><nav>menu</nav>\
                    <h2>Install</h2><p>Run make &amp; see the <a href=\"/api\">API</a>.</p>\
                    <ul><li>one</li><li>two</li></ul><script>alert(1)</script></body></html>";
        let md = crate::html::to_markdown(html, Some(&base), false);
        assert_eq!(md, "# x\n\n## Install\n\nRun make & see the [API](https://docs.example.com/api).\n\n- one\n- two");
    }
    #[test]
    fn canonicalization_dedupes_tracking_and_passages_rank_terms() {
        assert_eq!(canonical_url("https://example.com/docs/?utm_source=x&page=2#top"), "https://example.com/docs/?page=2");
        let md = "Intro filler text that is long enough to ignore.\n\nRust lifetimes validate references at compile time and prevent dangling pointers.\n\nUnrelated paragraph with enough text to be a candidate.";
        let passages = evidence_passages(md, "rust lifetimes", 2);
        assert_eq!(passages.len(), 1);
        assert!(passages[0].contains("validate references"));
        assert_eq!(host_kind("doc.rust-lang.org"), "documentation service");
    }
}
