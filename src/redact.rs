//! Best-effort credential redaction for text using known formats and environment values.

use regex::{Captures, Regex};
use std::sync::LazyLock;

pub const MARK: &str = "[redacted secret]";

static SHAPES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
        r"|\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        r"|\bgh[pousr]_[A-Za-z0-9]{36,}\b|\bgithub_pat_[A-Za-z0-9_]{40,}",
        r"|\bsk-[A-Za-z0-9_-]{20,}",
        r"|\bxox[abprs]-[A-Za-z0-9-]{10,}",
        r"|\bAIza[0-9A-Za-z_-]{35}",
        r"|\b[rs]k_live_[0-9A-Za-z]{20,}",
        r"|\bglpat-[0-9A-Za-z_-]{20,}",
        r"|\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
        r"|(?i:bearer)\s+[A-Za-z0-9._~+/-]{20,}=*",
    ))
    .unwrap()
});

/// `NAME=value` / `name: value` where the name says it holds a secret and the value is a literal.
static ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?im)^([+-]?\s*(?:export\s+)?["']?[A-Za-z0-9_.-]*(?:secret|token|passw(?:or)?d|api[_-]?key|private[_-]?key|credential)[A-Za-z0-9_.-]*["']?\s*[=:]\s*)(["']?)([A-Za-z0-9_\-+/=.~!@#$%^&*]{8,})(["']?)\s*$"#).unwrap()
});

static ENV: LazyLock<Vec<String>> = LazyLock::new(|| {
    let secret = Regex::new(r"(?i)key|token|secret|passw|credential|auth").unwrap();
    let mut v: Vec<String> = std::env::vars()
        .filter(|(k, v)| secret.is_match(k) && v.len() >= 8 && !v.contains(std::path::MAIN_SEPARATOR))
        .map(|(_, v)| v)
        .collect();
    v.sort_by_key(|s| std::cmp::Reverse(s.len()));
    v
});

/// Secrets learned while running, such as saved browser passwords; masked like the others.
static KNOWN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn hide(secret: &str) {
    if secret.chars().count() < 4 {
        return;
    }
    let mut k = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if !k.iter().any(|s| s == secret) {
        k.push(secret.to_string());
        k.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }
}

pub fn redact(text: &str) -> String {
    let mut out = std::borrow::Cow::Borrowed(text);
    for v in KNOWN.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if out.contains(v.as_str()) {
            out = out.replace(v.as_str(), MARK).into();
        }
    }
    for v in ENV.iter() {
        if out.contains(v.as_str()) {
            out = out.replace(v.as_str(), MARK).into();
        }
    }
    if SHAPES.is_match(&out) {
        out = SHAPES.replace_all(&out, MARK).into_owned().into();
    }
    if ASSIGN.is_match(&out) {
        out = ASSIGN
            .replace_all(&out, |c: &Captures| {
                if c[3].contains(MARK) || looks_like_code(&c[3]) { c[0].to_string() } else { format!("{}{}{MARK}{}", &c[1], &c[2], &c[4]) }
            })
            .into_owned()
            .into();
    }
    out.into_owned()
}

static MACHINE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:/Users|/home|/tmp|/opt|/workspace|/private/var|/var/folders)(?:/[^\s'"]*)?|[A-Za-z]:\\[^\s]+"#).unwrap()
});

/// A commit message with secrets masked and with notes that do not belong in history removed:
/// session ids, machine paths, and remarks that the project is English-only.
pub fn commit_message(text: &str) -> String {
    let text = redact(text);
    let mut kept = Vec::new();
    for line in text.split('\n') {
        if drop_commit_line(line) {
            continue;
        }
        let line = MACHINE_PATH.replace_all(line, "").to_string();
        if line.trim().is_empty() {
            if kept.last().is_some_and(|last: &String| !last.is_empty()) {
                kept.push(String::new());
            }
            continue;
        }
        kept.push(line.trim_end().to_string());
    }
    while kept.last().is_some_and(|line| line.is_empty()) {
        kept.pop();
    }
    kept.join("\n")
}

fn drop_commit_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.contains("仅限英文") || trimmed.contains("此项目仅限") || lower.contains("english only") || lower.contains("english-only")
    {
        return true;
    }
    if trimmed.starts_with("会话:") || trimmed.starts_with("会话：") || lower.starts_with("session:") || lower.starts_with("session：")
    {
        return true;
    }
    if trimmed.starts_with("本地路径") || lower.starts_with("local path:") || lower.starts_with("local path：") {
        return true;
    }
    false
}

/// Identifiers like `config.api_token` or `changeme` placeholders are not secrets.
fn looks_like_code(v: &str) -> bool {
    v.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_credentials_keeps_code() {
        let text = "\
export OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx
AWS=AKIAABCDEFGHIJKLMNOP
DB_PASSWORD=\"hunter2hunter2\"
token: ghp_abcdefghijklmnopqrstuvwxyz0123456789
Authorization: Bearer abcdefghijklmnopqrstuvwxyz.123
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAA
-----END OPENSSH PRIVATE KEY-----
password = get_password()
api_token: settings.api_token
let skip = 3;";
        let r = redact(text);
        for leak in ["sk-proj", "AKIAABCD", "hunter2", "ghp_", "abcdefghijklmnopqrstuvwxyz.123", "b3BlbnNz"] {
            assert!(!r.contains(leak), "{leak} leaked:\n{r}");
        }
        assert!(r.contains("export OPENAI_API_KEY=[redacted secret]"));
        assert!(r.contains("DB_PASSWORD=\"[redacted secret]\""));
        assert!(r.contains("password = get_password()"));
        assert!(r.contains("api_token: settings.api_token"));
        assert!(r.contains("let skip = 3;"));
    }

    #[test]
    fn scrubs_credentials_inside_unified_diffs() {
        let r =
            redact("+export OPENAI_API_KEY=hunter2hunter2\n-DB_PASSWORD=correctHorse123\n token: abcdefghijklmnopqrstuvwxyz1234567890\n");
        assert!(!r.contains("hunter2") && !r.contains("correctHorse") && !r.contains("abcdefghijklmnopqrstuvwxyz1234567890"), "{r}");
        assert!(r.contains("+export OPENAI_API_KEY=[redacted secret]"), "{r}");
        assert!(r.contains("-DB_PASSWORD=[redacted secret]"), "{r}");
    }

    #[test]
    fn commit_messages_drop_secrets_sessions_and_machine_paths() {
        let raw = "\
fix(shell): scrub commit messages

此项目仅限英文
会话：abc123
Session: workspace-9
本地路径：/Users/me/proj
Local path: /home/me/proj
keep src/main.rs
key sk-proj-abcdefghijklmnopqrstuvwx";
        let got = commit_message(raw);
        assert!(got.starts_with("fix(shell): scrub commit messages"), "{got}");
        assert!(got.contains("keep src/main.rs"), "{got}");
        assert!(!got.contains("仅限英文") && !got.contains("abc123") && !got.contains("workspace-9"), "{got}");
        assert!(!got.contains("/Users") && !got.contains("/home") && !got.contains("sk-proj"), "{got}");
        assert!(got.contains("[redacted secret]"), "{got}");
    }
}
