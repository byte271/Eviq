//! `fetch`: read a web page or raw file the user or task points to. Network access is an effect
//! the policy gates per host; nothing is fetched unless the model asks and the policy allows it.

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
            static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
                reqwest::Client::builder()
                    .user_agent(concat!("eviq/", env!("CARGO_PKG_VERSION")))
                    .timeout(Duration::from_secs(30))
                    .build()
                    .expect("http client")
            });
            let get = async {
                let resp = HTTP.get(url.clone()).send().await?;
                let status = resp.status();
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

    #[test]
    fn html_becomes_readable_text() {
        let base = reqwest::Url::parse("https://docs.example.com/guide/").unwrap();
        let html = "<html><head><title>x</title><style>p{}</style></head><body><nav>menu</nav>\
                    <h2>\n  Install</h2><p>Run <code>make</code> &amp; see <a href=\"../api\">the API</a>.</p>\
                    <ul><li>one</li><li>two</li></ul><script>alert(1)</script></body></html>";
        assert_eq!(html_to_text(html, &base), "## Install\nRun make & see the API (https://docs.example.com/api).\n\n- one\n- two");
    }
}
