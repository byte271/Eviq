//! HTML to Markdown, for `fetch` and the browser. A tolerant tokenizer feeds a streaming converter:
//! headings, paragraphs, lists (nested and numbered), links, emphasis, inline code, code blocks
//! with their language, block quotes, tables and images. Navigation, scripts, forms, cookie
//! banners and hidden elements are dropped, and when a page has a `<main>` or `<article>` only that
//! is kept. With `refs`, elements marked `data-eviq-ref` (by the browser) show their number, so
//! the model can act on them: `[#12 button: Sign in]`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

const VOID: &[&str] = &["br", "hr", "img", "input", "meta", "link", "area", "base", "col", "embed", "param", "source", "track", "wbr"];
const RAW: &[&str] = &["script", "style", "textarea", "title", "noscript", "template"];
const SKIP: &[&str] = &[
    "script", "style", "noscript", "svg", "canvas", "iframe", "template", "object", "embed", "video", "audio", "map", "head", "nav",
    "footer", "aside", "dialog", "select", "datalist",
];
/// Form controls are dropped from plain pages but kept, with refs, for the browser.
const CONTROLS: &[&str] = &["form", "button", "input", "textarea", "select", "label"];
const NOISE: &[&str] = &[
    "cookie",
    "consent",
    "newsletter",
    "subscribe",
    "advert",
    "sponsor",
    "share-",
    "social",
    "breadcrumb",
    "skip-link",
    "sr-only",
    "visually-hidden",
    "popup",
    "modal",
];
const BLOCK: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "main",
    "header",
    "figure",
    "figcaption",
    "details",
    "summary",
    "address",
    "dl",
    "dt",
    "dd",
    "center",
    "fieldset",
    "legend",
    "caption",
];

enum Token<'a> {
    Text(&'a str),
    Open(String, HashMap<String, String>, bool),
    Close(String),
}

fn attrs(src: &str) -> HashMap<String, String> {
    static ATTR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?"#).expect("valid regex"));
    ATTR.captures_iter(src)
        .map(|c| {
            let v = c.get(2).or(c.get(3)).or(c.get(4)).map_or("", |m| m.as_str());
            (c[1].to_ascii_lowercase(), decode(v))
        })
        .collect()
}

fn tokens(html: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let b = html.as_bytes();
    let mut i = 0;
    let mut text = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &html[i..];
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map(|e| e + 3)
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            rest.find('>').map(|e| e + 1)
        } else if rest.len() > 1 && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'/') {
            tag_end(rest)
        } else {
            None
        };
        let Some(end) = end else {
            i += 1;
            continue;
        };
        if text < i {
            out.push(Token::Text(&html[text..i]));
        }
        let tag = &rest[..end];
        i += end;
        text = i;
        if let Some(name) = tag.strip_prefix("</") {
            let name: String = name.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
            out.push(Token::Close(name));
            continue;
        }
        if tag.starts_with("<!") || tag.starts_with("<?") {
            continue;
        }
        let inner = tag[1..tag.len() - 1].trim_end_matches('/');
        let name: String = inner.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().to_ascii_lowercase();
        let self_closing = tag.ends_with("/>");
        let a = attrs(&inner[name.len()..]);
        if RAW.contains(&name.as_str()) && !self_closing {
            // Raw text runs to the matching close tag, whatever it contains.
            let close = format!("</{name}");
            let lower = html[i..].to_ascii_lowercase();
            let stop = lower.find(&close).map_or(html.len(), |k| i + k);
            out.push(Token::Open(name.clone(), a, false));
            out.push(Token::Text(&html[i..stop]));
            out.push(Token::Close(name));
            i = html[stop..].find('>').map_or(html.len(), |k| stop + k + 1);
            text = i;
            continue;
        }
        out.push(Token::Open(name, a, self_closing));
    }
    if text < b.len() {
        out.push(Token::Text(&html[text..]));
    }
    out
}

/// The end of a tag starting at `s[0] == '<'`, skipping `>` inside quoted attributes.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (k, c) in s.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(k + 1),
            (None, '<') => return None,
            _ => {}
        }
    }
    None
}

pub fn decode(s: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#[xX][0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);").expect("valid regex"));
    if !s.contains('&') {
        return s.to_string();
    }
    ENTITY
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            let ch = if let Some(hex) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = e.strip_prefix('#') {
                dec.parse().ok().and_then(char::from_u32)
            } else {
                Some(match e {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    "nbsp" => ' ',
                    "mdash" => '—',
                    "ndash" => '–',
                    "hellip" => '…',
                    "copy" => '©',
                    "reg" => '®',
                    "trade" => '™',
                    "laquo" => '«',
                    "raquo" => '»',
                    "rsquo" | "lsquo" => '\'',
                    "rdquo" | "ldquo" => '"',
                    "times" => '×',
                    "middot" => '·',
                    "bull" => '•',
                    "larr" => '←',
                    "rarr" => '→',
                    _ => return c[0].to_string(),
                })
            };
            ch.map_or_else(|| c[0].to_string(), String::from)
        })
        .into_owned()
}

fn noisy(a: &HashMap<String, String>) -> bool {
    if a.contains_key("hidden") || a.get("aria-hidden").is_some_and(|v| v == "true") {
        return true;
    }
    if a.get("role").is_some_and(|r| matches!(r.as_str(), "navigation" | "banner" | "contentinfo" | "search" | "dialog" | "complementary"))
    {
        return true;
    }
    let names = format!("{} {}", a.get("class").map_or("", String::as_str), a.get("id").map_or("", String::as_str)).to_ascii_lowercase();
    NOISE.iter().any(|n| names.contains(n))
}

struct List {
    ordered: bool,
    n: usize,
}

struct Table {
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: Option<usize>,
}

struct Writer<'u> {
    out: String,
    base: Option<&'u reqwest::Url>,
    refs: bool,
    lists: Vec<List>,
    quote: usize,
    pre: Option<usize>,
    /// Inline spans waiting for their close tag: (tag, start in `out`, link target or marker).
    spans: Vec<(String, usize, String)>,
    tables: Vec<Table>,
}

impl Writer<'_> {
    fn prefix(&self) -> String {
        "> ".repeat(self.quote)
    }

    /// Ends the current line and leaves `n - 1` blank lines, never more than one.
    fn breaks(&mut self, n: usize) {
        if self.tables.last().is_some_and(|t| t.cell.is_some()) {
            self.out.push(' ');
            return;
        }
        let trimmed = self.out.trim_end_matches([' ', '\t']).len();
        self.out.truncate(trimmed);
        if self.out.is_empty() {
            return;
        }
        let have = self.out.len() - self.out.trim_end_matches(['\n', '>', ' ']).len();
        let have = self.out[self.out.len() - have..].matches('\n').count();
        let p = self.prefix();
        for _ in have..n.min(2) {
            self.out.push('\n');
            self.out.push_str(p.trim_end());
        }
        if !p.is_empty() && self.out.ends_with('>') {
            self.out.push(' ');
        }
    }

    fn text(&mut self, t: &str) {
        if self.pre.is_some() {
            self.out.push_str(&decode(t));
            return;
        }
        let t = decode(t);
        let mut words = t.split_whitespace().peekable();
        if words.peek().is_none() {
            if !t.is_empty() && !self.out.ends_with([' ', '\n']) && !self.out.is_empty() {
                self.out.push(' ');
            }
            return;
        }
        if t.starts_with(char::is_whitespace) && !self.out.ends_with([' ', '\n', '[', '(']) && !self.out.is_empty() {
            self.out.push(' ');
        }
        let joined: Vec<&str> = words.collect();
        self.out.push_str(&joined.join(" "));
        if t.ends_with(char::is_whitespace) {
            self.out.push(' ');
        }
    }

    /// Wraps the text written since `start` in `open` and `close`, unless it is empty.
    fn wrap(&mut self, start: usize, open: &str, close: &str) {
        let inner = self.out.split_off(start.min(self.out.len()));
        let lead = if inner.starts_with(' ') { " " } else { "" };
        let trail = if inner.ends_with(' ') { " " } else { "" };
        let t = inner.trim();
        if !t.is_empty() {
            self.out.push_str(&format!("{lead}{open}{t}{close}{trail}"));
        } else {
            self.out.push_str(lead);
        }
    }

    fn url(&self, href: &str) -> Option<String> {
        if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
            return None;
        }
        Some(match self.base.and_then(|b| b.join(href).ok()) {
            Some(u) => u.to_string(),
            None => href.to_string(),
        })
    }
}

/// Markdown for a page. Relative links resolve against `base`.
pub fn to_markdown(html: &str, base: Option<&reqwest::Url>, refs: bool) -> String {
    let toks = tokens(html);
    // Prefer the page's main content when it marks one.
    let mut title = String::new();
    let mut range = 0..toks.len();
    for (k, t) in toks.iter().enumerate() {
        if let Token::Open(n, ..) = t
            && n == "title"
            && let Some(Token::Text(s)) = toks.get(k + 1)
        {
            title = decode(s).split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
    if !refs {
        for want in ["main", "article"] {
            if let Some(s) = toks.iter().position(|t| matches!(t, Token::Open(n, ..) if n == want)) {
                let mut depth = 0;
                let mut e = toks.len();
                for (k, t) in toks.iter().enumerate().skip(s) {
                    match t {
                        Token::Open(n, _, false) if n == want => depth += 1,
                        Token::Close(n) if n == want => {
                            depth -= 1;
                            if depth == 0 {
                                e = k;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let text: usize = toks[s..e].iter().map(|t| if let Token::Text(x) = t { x.trim().len() } else { 0 }).sum();
                if text > 400 {
                    range = s..e + 1;
                    break;
                }
            }
        }
    }
    let mut w = Writer { out: String::new(), base, refs, lists: Vec::new(), quote: 0, pre: None, spans: Vec::new(), tables: Vec::new() };
    // Open elements, and how many of them are being skipped.
    let mut stack: Vec<(String, bool)> = Vec::new();
    let mut skipping = 0usize;
    let mut has_h1 = false;
    for t in &toks[range] {
        match t {
            Token::Text(s) => {
                if skipping == 0 {
                    w.text(s);
                }
            }
            Token::Open(name, a, self_closing) => {
                let n = name.as_str();
                // Implicitly closed elements.
                if matches!(n, "li" | "p" | "tr" | "td" | "th" | "dt" | "dd" | "option")
                    && let Some(pos) = stack.iter().rposition(|(s, _)| s == n || (n == "td" && s == "th") || (n == "th" && s == "td"))
                    && !stack[pos + 1..].iter().any(|(s, _)| matches!(s.as_str(), "ul" | "ol" | "table" | "div"))
                {
                    while stack.len() > pos {
                        let (s, skip) = stack.pop().expect("non-empty");
                        skipping -= usize::from(skip);
                        if skipping == 0 {
                            close(&mut w, &s);
                        }
                    }
                }
                let control = CONTROLS.contains(&n) && !refs;
                let skip = SKIP.contains(&n) && !(refs && n == "select") || control || noisy(a);
                let void = VOID.contains(&n) || *self_closing;
                if !void {
                    stack.push((name.clone(), skip));
                    skipping += usize::from(skip);
                }
                if skipping > 0 || (void && skip) {
                    continue;
                }
                if n == "h1" {
                    has_h1 = true;
                }
                open(&mut w, n, a, void);
            }
            Token::Close(name) => {
                let Some(pos) = stack.iter().rposition(|(s, _)| s == name) else { continue };
                while stack.len() > pos {
                    let (s, skip) = stack.pop().expect("non-empty");
                    let was = skipping;
                    skipping -= usize::from(skip);
                    if was == 0 {
                        close(&mut w, &s);
                    }
                }
            }
        }
    }
    while let Some((s, skip)) = stack.pop() {
        let was = skipping;
        skipping -= usize::from(skip);
        if was == 0 {
            close(&mut w, &s);
        }
    }
    let mut out = String::new();
    if !title.is_empty() && !has_h1 {
        out.push_str(&format!("# {title}\n\n"));
    }
    static BLANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[ \t]*\n(?:[ \t]*\n)+").expect("valid regex"));
    let body: Vec<&str> = w.out.lines().map(str::trim_end).collect();
    out.push_str(BLANKS.replace_all(body.join("\n").trim(), "\n\n").as_ref());
    out
}

fn open(w: &mut Writer, n: &str, a: &HashMap<String, String>, void: bool) {
    let r = a.get("data-eviq-ref").filter(|_| w.refs);
    match n {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            w.breaks(2);
            let level = n[1..].parse::<usize>().unwrap_or(1);
            w.out.push_str(&format!("{} ", "#".repeat(level)));
        }
        "br" => {
            if w.pre.is_some() {
                w.out.push('\n');
            } else {
                w.breaks(1);
            }
        }
        "hr" => {
            w.breaks(2);
            w.out.push_str("---");
            w.breaks(2);
        }
        "pre" => {
            w.breaks(2);
            let lang = a
                .get("class")
                .and_then(|c| c.split_whitespace().find_map(|x| x.strip_prefix("language-").or_else(|| x.strip_prefix("lang-"))));
            w.out.push_str(&format!("```{}\n", lang.unwrap_or("")));
            w.pre = Some(w.out.len());
        }
        "code" if w.pre.is_some() => {
            // A language on the inner code element names the whole block.
            if let (Some(start), Some(lang)) =
                (w.pre, a.get("class").and_then(|c| c.split_whitespace().find_map(|x| x.strip_prefix("language-"))))
                && w.out.len() == start
                && w.out.ends_with("```\n")
            {
                w.out.truncate(start - 1);
                w.out.push_str(&format!("{lang}\n"));
                w.pre = Some(w.out.len());
            }
        }
        "code" | "kbd" | "samp" | "tt" => w.spans.push(("code".into(), w.out.len(), String::new())),
        "strong" | "b" => w.spans.push((n.into(), w.out.len(), "**".into())),
        "em" | "i" | "cite" => w.spans.push((n.into(), w.out.len(), "*".into())),
        "del" | "s" | "strike" => w.spans.push((n.into(), w.out.len(), "~~".into())),
        "a" => {
            let href = a.get("href").and_then(|h| w.url(h)).unwrap_or_default();
            let tag = r.map(|r| format!(" #{r}")).unwrap_or_default();
            w.spans.push(("a".into(), w.out.len(), format!("{href}\u{1}{tag}")));
        }
        "img" => {
            let alt = a.get("alt").map(|s| s.trim()).unwrap_or("");
            if !alt.is_empty() {
                let src = a.get("src").and_then(|s| w.url(s)).filter(|s| !s.starts_with("data:"));
                match src {
                    Some(s) => w.out.push_str(&format!("![{alt}]({s})")),
                    None => w.out.push_str(&format!("![{alt}]")),
                }
            }
        }
        "ul" | "ol" | "menu" => {
            w.breaks(if w.lists.is_empty() { 2 } else { 1 });
            let start = a.get("start").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
            w.lists.push(List { ordered: n == "ol", n: start.saturating_sub(1) });
        }
        "li" => {
            w.breaks(1);
            let depth = w.lists.len().saturating_sub(1);
            let marker = match w.lists.last_mut() {
                Some(l) if l.ordered => {
                    l.n += 1;
                    format!("{}. ", l.n)
                }
                _ => "- ".into(),
            };
            w.out.push_str(&format!("{}{marker}", "  ".repeat(depth)));
        }
        "blockquote" => {
            w.breaks(2);
            w.quote += 1;
            w.out.push_str("> ");
        }
        "table" => {
            w.breaks(2);
            w.tables.push(Table { rows: Vec::new(), row: Vec::new(), cell: None });
        }
        "td" | "th" => {
            if let Some(t) = w.tables.last_mut() {
                t.cell = Some(w.out.len());
            }
        }
        "button" | "input" | "textarea" | "select" | "summary" if w.refs => {
            let label = a
                .get("aria-label")
                .or(a.get("value").filter(|_| n == "input"))
                .or(a.get("placeholder"))
                .or(a.get("name"))
                .or(a.get("title"))
                .cloned()
                .unwrap_or_default();
            let kind = match (n, a.get("type").map(String::as_str)) {
                ("input", Some(t)) if !matches!(t, "text" | "") => format!("input {t}"),
                ("input", _) => "input".into(),
                (n, _) => n.into(),
            };
            let reference = r.map(|r| format!("#{r} ")).unwrap_or_default();
            if void || n != "button" {
                let value = a.get("value").filter(|v| !v.is_empty() && n != "input").map(|v| format!(" = {v:?}")).unwrap_or_default();
                w.out.push_str(&format!(" [{reference}{kind}: {label}{value}] "));
            } else {
                w.spans.push(("button".into(), w.out.len(), format!("{reference}{kind}")));
            }
        }
        _ if BLOCK.contains(&n) => w.breaks(2),
        _ => {}
    }
    // Other clickable elements (role=button, onclick, contenteditable) keep their ref too.
    if let Some(r) = r
        && !matches!(n, "a" | "button" | "input" | "textarea" | "select" | "summary")
        && !void
    {
        w.spans.push((format!("ref:{n}"), w.out.len(), format!("#{r}")));
    }
}

fn close(w: &mut Writer, n: &str) {
    if let Some(k) = w.spans.iter().rposition(|(t, ..)| t.strip_prefix("ref:") == Some(n)) {
        let (_, start, r) = w.spans.remove(k);
        w.wrap(start, &format!("[{r}: "), "]");
    }
    match n {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => w.breaks(2),
        "pre" => {
            if let Some(start) = w.pre.take() {
                let body = w.out.split_off(start);
                w.out.push_str(body.trim_matches('\n'));
                w.out.push_str("\n```");
                w.breaks(2);
            }
        }
        "code" | "kbd" | "samp" | "tt" | "strong" | "b" | "em" | "i" | "cite" | "del" | "s" | "strike" | "a" | "button" => {
            let Some(k) = w.spans.iter().rposition(|(t, ..)| {
                t == n || (n != "a" && n != "button" && matches!(t.as_str(), "code") && matches!(n, "kbd" | "samp" | "tt"))
            }) else {
                return;
            };
            let (tag, start, extra) = w.spans.remove(k);
            match tag.as_str() {
                "code" => {
                    let fence = if w.out[start..].contains('`') { "``" } else { "`" };
                    w.wrap(start, fence, fence);
                }
                "a" => {
                    let (href, tag) = extra.split_once('\u{1}').unwrap_or((&extra, ""));
                    match (href.is_empty(), tag.is_empty()) {
                        (true, true) => {}
                        (false, _) => w.wrap(start, "[", &format!("]({href}){tag}")),
                        (true, false) => w.wrap(start, "[", &format!("]{tag}")),
                    }
                }
                "button" => w.wrap(start, &format!("[{extra}: "), "]"),
                _ => w.wrap(start, &extra, &extra),
            }
        }
        "ul" | "ol" | "menu" => {
            w.lists.pop();
            w.breaks(if w.lists.is_empty() { 2 } else { 1 });
        }
        "blockquote" => {
            // Drop the empty quoted lines left at the end before the quote ends.
            loop {
                let t = w.out.trim_end_matches(' ');
                let cut = if t.ends_with("\n>") { 2 } else { usize::from(t.ends_with('\n')) };
                let keep = t.len() - cut;
                w.out.truncate(keep);
                if cut == 0 {
                    break;
                }
            }
            w.quote = w.quote.saturating_sub(1);
            w.breaks(2);
        }
        "td" | "th" => {
            if let Some(t) = w.tables.last_mut()
                && let Some(start) = t.cell.take()
            {
                let cell = w.out.split_off(start.min(w.out.len()));
                t.row.push(cell.split_whitespace().collect::<Vec<_>>().join(" ").replace('|', "\\|"));
            }
        }
        "tr" => {
            if let Some(t) = w.tables.last_mut() {
                let row = std::mem::take(&mut t.row);
                if !row.is_empty() {
                    t.rows.push(row);
                }
            }
        }
        "table" => {
            if let Some(mut t) = w.tables.pop() {
                if !t.row.is_empty() {
                    t.rows.push(std::mem::take(&mut t.row));
                }
                let cols = t.rows.iter().map(Vec::len).max().unwrap_or(0);
                if cols > 0 {
                    for (k, row) in t.rows.iter().enumerate() {
                        let mut cells = row.clone();
                        cells.resize(cols, String::new());
                        w.out.push_str(&format!("| {} |", cells.join(" | ")));
                        w.breaks(1);
                        if k == 0 {
                            w.out.push_str(&format!("|{}|", vec!["---"; cols].join("|")));
                            w.breaks(1);
                        }
                    }
                }
                w.breaks(2);
            }
        }
        _ if BLOCK.contains(&n) || n == "li" => w.breaks(if n == "li" { 1 } else { 2 }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> String {
        let base = reqwest::Url::parse("https://docs.example.com/guide/").unwrap();
        to_markdown(html, Some(&base), false)
    }

    #[test]
    fn structure_survives() {
        let html = r#"<html><head><title>Guide</title><style>p{}</style></head><body>
            <nav><a href="/">Home</a></nav>
            <h2>Install</h2><p>Run <code>make</code> &amp; see the <a href="api">API</a>.</p>
            <ul><li>one</li><li>two<ul><li>inner</li></ul></li></ul>
            <ol start="3"><li>three</li><li>four</li></ol>
            <pre><code class="language-rust">fn main() {
    println!("&lt;hi&gt;");
}</code></pre>
            <blockquote><p>Quoted <strong>bold</strong> and <em>soft</em>.</p></blockquote>
            <table><tr><th>Name</th><th>Size</th></tr><tr><td>a.rs</td><td>10</td></tr></table>
            <div class="cookie-banner">Accept cookies</div>
            <script>alert(1)</script><footer>© 2026</footer></body></html>"#;
        let out = md(html);
        let expected = "# Guide\n\n## Install\n\nRun `make` & see the [API](https://docs.example.com/guide/api).\n\n\
                        - one\n- two\n  - inner\n\n3. three\n4. four\n\n\
                        ```rust\nfn main() {\n    println!(\"<hi>\");\n}\n```\n\n\
                        > Quoted **bold** and *soft*.\n\n\
                        | Name | Size |\n|---|---|\n| a.rs | 10 |";
        assert_eq!(out, expected);
    }

    #[test]
    fn main_content_wins_and_refs_mark_controls() {
        let filler = "Lorem ipsum dolor sit amet. ".repeat(20);
        let html = format!("<body><div>Sidebar junk</div><main><h1>Title</h1><p>{filler}</p></main><div>More junk</div></body>");
        let out = md(&html);
        assert!(out.starts_with("# Title") && !out.contains("junk"), "{out}");
        let page = r#"<body><form><label>Email <input type="email" name="email" data-eviq-ref="3"></label>
            <button data-eviq-ref="4">Sign <b>in</b></button></form><a href="/help" data-eviq-ref="5">Help</a></body>"#;
        let out = to_markdown(page, None, true);
        assert!(out.contains("[#3 input email: email]"), "{out}");
        assert!(out.contains("[#4 button: Sign **in**]"), "{out}");
        assert!(out.contains("[Help](/help) #5"), "{out}");
        let plain = to_markdown(page, None, false);
        assert!(!plain.contains("Sign"), "forms are dropped from plain pages: {plain}");
    }

    #[test]
    fn broken_html_does_not_break_it() {
        let out = md("<p>one<p>two <b>bold <i>both</b> tail</i><li>loose<div>x</div> 2 < 3 > 1");
        assert!(out.contains("one\n\ntwo **bold *both***"), "{out}");
        assert!(out.contains("2 < 3 > 1"), "{out}");
        assert_eq!(decode("&lt;&#x41;&#66;&unknown;"), "<AB&unknown;");
    }
}

#[cfg(test)]
mod sample {
    /// `EVIQ_HTML=page.html cargo test html::sample -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn convert_a_saved_page() {
        let Ok(path) = std::env::var("EVIQ_HTML") else { return };
        let html = std::fs::read_to_string(path).unwrap();
        println!("{}", super::to_markdown(&html, None, false));
    }
}
