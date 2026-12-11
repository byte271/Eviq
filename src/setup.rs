//! First-run setup: pick an endpoint, store its key privately, verify it by listing models (no
//! tokens spent), and choose a model and permission mode. Re-run any time with `eviq setup`.

use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::config::config_dir;
use crate::ui::{dim, paint};

const LOCAL: [(&str, &str); 3] =
    [("Ollama", "http://localhost:11434/v1"), ("LM Studio", "http://localhost:1234/v1"), ("llama.cpp", "http://localhost:8080/v1")];

pub fn keys_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("keys.toml"))
}

/// The stored key for `provider`, if setup saved one.
pub fn stored_key(provider: &str) -> Option<String> {
    let text = fs::read_to_string(keys_path()?).ok()?;
    text.parse::<toml::Table>().ok()?.get(provider)?.as_str().map(str::to_string)
}

pub async fn run() -> Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!("setup needs an interactive terminal");
    }
    println!("{}  {}\n", paint("1", "Eviq setup"), dim("nothing here leaves this machine except requests to the endpoint you pick"));
    let http = reqwest::Client::builder().connect_timeout(Duration::from_millis(600)).timeout(Duration::from_secs(15)).build()?;
    if quick(&http).await? {
        return Ok(());
    }
    let mut local = Vec::new();
    for (name, base) in LOCAL {
        if let Ok(models) = models(&http, "openai", base, None).await {
            local.push((name, base, models));
        }
    }
    let presets = crate::config::PRESETS;
    let mut options = vec!["ChatGPT Plus or Pro plan (sign in, no API key)".to_string(), "Anthropic (Claude)".into(), "OpenAI".into()];
    options.extend(local.iter().map(|(n, b, m)| format!("{n} at {b} ({} models)", m.len())));
    options.extend(presets.iter().map(|(id, url, _)| format!("{id:<12}{}", dim(url))));
    options.push("Other OpenAI- or Anthropic-compatible endpoint".into());
    let pick = choose("Model endpoint", &options, 1)?;
    if pick == 0 {
        return login(Some("chatgpt")).await;
    }
    let pick = pick - 1;
    let first_preset = 2 + local.len();
    let (provider, base, key, found) = if (first_preset..first_preset + presets.len()).contains(&pick) {
        let (id, url, _) = presets[pick - first_preset];
        let key = secret(&format!("{id} API key"))?;
        let found = models(&http, "openai", url, Some(&key)).await.context("the key was rejected")?;
        (id, None, Some(key), found)
    } else if pick < 2 {
        let (provider, base) = if pick == 0 { ("anthropic", "https://api.anthropic.com") } else { ("openai", "https://api.openai.com/v1") };
        let key = secret(&format!("{} API key", if pick == 0 { "Anthropic" } else { "OpenAI" }))?;
        let found = models(&http, provider, base, Some(&key)).await.context("the key was rejected")?;
        (provider, None, Some(key), found)
    } else if pick < first_preset {
        let (_, base, found) = local.swap_remove(pick - 2);
        ("openai", Some(base.to_string()), None, found)
    } else {
        let base = ask("Base URL", "")?;
        let key = Some(secret("API key (empty for none)")?).filter(|k| !k.is_empty());
        let provider =
            if key.as_deref().is_some_and(|k| k.starts_with("sk-ant-")) || base.contains("anthropic") { "anthropic" } else { "openai" };
        let found = models(&http, provider, &base, key.as_deref()).await.unwrap_or_default();
        (provider, Some(base), key, found)
    };
    println!(
        "{} {provider} endpoint verified{}",
        paint("1", "✓"),
        if found.is_empty() { String::new() } else { format!(", {} models", found.len()) }
    );
    let model = if found.is_empty() {
        ask("Model", default_model(provider))?
    } else {
        let shown: Vec<String> = found.iter().take(15).cloned().collect();
        let default = best(provider, &found);
        let best = shown.iter().position(|m| *m == default || m.contains("coder")).unwrap_or(0);
        shown[choose("Model", &shown, best)?].clone()
    };
    let modes = [
        "guarded  edits run freely (every one is rewindable), commands ask unless read-only",
        "go       ordinary commands run inside the sandbox; deletes, pushes, installs and network ask",
        "ask      every edit and command asks",
        "auto     nothing asks except installs and network",
        "plan     read-only",
    ];
    let mode = modes[choose("Permission mode", &modes.map(String::from), 0)?].split_whitespace().next().unwrap().to_string();
    let scout = scout(provider, &found)?;

    if let Some(key) = key {
        save_key(provider, &key)?;
    }
    save(provider, &model, base, Some(mode), scout)
}

/// The one-step start: paste an Anthropic or OpenAI key, and everything else takes its default.
/// Returns false to fall through to the full menu.
async fn quick(http: &reqwest::Client) -> Result<bool> {
    println!(
        "{}",
        dim(
            "Paste an Anthropic, OpenAI, or Meta Model API key to start right away, or press Enter for more choices\n(ChatGPT sign-in, local models, other providers)."
        )
    );
    let key = secret("API key")?;
    let key = key.trim();
    if key.is_empty() {
        return Ok(false);
    }
    let (provider, base) = if key.starts_with("sk-ant-") {
        ("anthropic", "https://api.anthropic.com")
    } else if key.starts_with("LLM_") {
        ("meta", "https://api.meta.ai/v1")
    } else if key.starts_with("sk-") && !key.starts_with("sk-or-") {
        ("openai", "https://api.openai.com/v1")
    } else {
        println!("{}", dim("Not sure which service that key is for; choose it below."));
        return Ok(false);
    };
    let found = match models(http, provider, base, Some(key)).await {
        Ok(found) => found,
        Err(e) => {
            println!("{} {provider} did not accept that key ({e:#}); choose the endpoint below.", paint("33", "!"));
            return Ok(false);
        }
    };
    let model = best(provider, &found);
    let scout = found.iter().find(|m| m.contains("haiku") || m.ends_with("-mini") || m.contains("-mini-")).cloned();
    save_key(provider, key)?;
    save(provider, &model, None, Some("guarded".into()), scout.clone())?;
    let scout = scout.map_or(String::new(), |s| format!(", scout {s}"));
    println!("{}", dim(&format!("Using {model}{scout}, guarded mode. Change any of it with `eviq setup` or in config.toml.")));
    Ok(true)
}

fn default_model(provider: &str) -> &'static str {
    if provider == "anthropic" {
        crate::config::DEFAULT_CLAUDE
    } else if provider == "meta" {
        "muse-ember-1.1"
    } else if provider == "tokenrouter" {
        "deepseek/deepseek-v4.1-flash-1017-free"
    } else if provider == "nvidia" {
        "moonshotai/kimi-k3.1-pro"
    } else {
        "gpt-5"
    }
}

/// The strongest sensible default among the models an endpoint lists.
fn best(provider: &str, found: &[String]) -> String {
    if let Some(m) = found.iter().find(|m| *m == crate::config::DEFAULT_CLAUDE) {
        return m.clone();
    }
    let prefer: &[&str] = if provider == "anthropic" {
        &["opus", "sonnet"]
    } else if provider == "meta" {
        &["muse-spark-1.3", "muse-ember-1.1"]
    } else if provider == "tokenrouter" {
        &["deepseek/deepseek-v4.1-flash-1017-free", "deepseek/"]
    } else if provider == "nvidia" {
        &["moonshotai/kimi-k3.1-pro", "kimi-k3", "nemotron-3-ultra"]
    } else {
        &["gpt-5"]
    };
    for p in prefer {
        if let Some(m) = found.iter().find(|m| m.contains(p) && !m.contains("mini") && !m.contains("nano")) {
            return m.clone();
        }
    }
    found.first().cloned().unwrap_or_else(|| default_model(provider).into())
}

/// Offers a fast, cheap model to answer simple questions and suggest habits; skipping is fine.
fn scout(provider: &str, found: &[String]) -> Result<Option<String>> {
    println!(
        "\n{}",
        dim(
            "A scout is a fast, cheap model on the same endpoint. It answers simple questions and suggests habits for you\nto confirm; your main model still does the real work. It costs a little per question."
        )
    );
    let cheap: Vec<String> =
        found.iter().filter(|m| ["haiku", "mini", "flash", "small", "lite"].iter().any(|k| m.contains(k))).take(6).cloned().collect();
    if cheap.is_empty() {
        let default = if provider == "anthropic" { "claude-haiku-5-5" } else { "" };
        let m = ask("Scout model (Enter for none)", default)?;
        return Ok(Some(m).filter(|m| !m.trim().is_empty() && m.trim() != "none"));
    }
    let mut options = cheap.clone();
    options.push("none".into());
    let pick = choose("Scout model", &options, 0)?;
    Ok(cheap.get(pick).cloned())
}

/// Signs in or stores a provider credential, then makes its selected model the default.
pub async fn login(provider: Option<&str>) -> Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!("login needs an interactive terminal for hidden credential entry");
    }
    let provider = match provider {
        Some(p) => p.to_ascii_lowercase(),
        None => {
            let mut options = vec!["chatgpt".to_string(), "anthropic".into(), "openai".into()];
            options.extend(crate::config::PRESETS.iter().map(|(id, _, _)| (*id).to_string()));
            options.sort();
            options.dedup();
            let default = options.iter().position(|p| p == "chatgpt").unwrap_or(0);
            options[choose("Provider", &options, default)?].clone()
        }
    };
    if provider == "chatgpt" {
        let http = crate::provider::http();
        let email = crate::chatgpt::login(&http).await?;
        println!("{} signed in as {email}; requests count against your ChatGPT plan", paint("1", "✓"));
        let found = crate::chatgpt::models(&http).await?;
        if found.is_empty() {
            bail!("this account lists no models for ChatGPT plan usage");
        }
        let shown: Vec<String> = found.into_iter().take(15).collect();
        let model = shown[choose("Model", &shown, 0)?].clone();
        return save("chatgpt", &model, None, None, None);
    }
    let (wire, base) = match provider.as_str() {
        "anthropic" => ("anthropic", "https://api.anthropic.com".to_string()),
        "openai" => ("openai", "https://api.openai.com/v1".to_string()),
        id => {
            let Some((_, base, _)) = crate::config::PRESETS.iter().find(|p| p.0 == id) else {
                bail!(
                    "unknown provider `{id}`; use chatgpt, anthropic, openai or one of: {}",
                    crate::config::PRESETS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
                );
            };
            ("openai", (*base).to_string())
        }
    };
    let key = secret(&format!("{provider} API key"))?;
    let key = key.trim();
    if key.is_empty() {
        bail!("empty API key");
    }
    let http = crate::provider::http();
    let found = models(&http, wire, &base, Some(key)).await.context("the key was rejected")?;
    save_key(&provider, key)?;
    let model = if found.is_empty() {
        ask("Model", default_model(&provider))?
    } else {
        let shown: Vec<String> = found.iter().take(15).cloned().collect();
        let default = best(&provider, &found);
        let best = shown.iter().position(|m| *m == default || m.contains("coder")).unwrap_or(0);
        shown[choose("Model", &shown, best)?].clone()
    };
    println!("{} {provider} credential stored privately", paint("1", "✓"));
    save(&provider, &model, None, None, None)
}

fn save(provider: &str, model: &str, base: Option<String>, mode: Option<String>, scout: Option<String>) -> Result<()> {
    let dir = config_dir().context("no config directory")?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("config.toml");
    let mut table: toml::Table = fs::read_to_string(&path).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
    table.insert("provider".into(), provider.into());
    table.insert("model".into(), model.into());
    if let Some(mode) = mode {
        table.insert("mode".into(), mode.into());
    }
    match scout {
        Some(s) => table.insert("scout".into(), s.into()),
        None => table.remove("scout"),
    };
    match base {
        Some(b) => table.insert("base_url".into(), b.into()),
        None => table.remove("base_url"),
    };
    crate::snapshot::durable_write(&path, toml::to_string(&table)?.as_bytes(), None)?;
    println!("{} saved {}\n\n{}", paint("1", "✓"), path.display(), dim(&format!("Run `eviq` in a project. Model: {model}.")));
    Ok(())
}

pub(crate) fn save_key(provider: &str, key: &str) -> Result<()> {
    let path = keys_path().context("no config directory")?;
    fs::create_dir_all(path.parent().context("no config directory")?)?;
    let _lock = crate::tasks::FileLock::acquire(&path.with_extension("lock"), "saving a provider key")?;
    let mut table: toml::Table = fs::read_to_string(&path).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
    table.insert(provider.into(), key.into());
    write_private(&path, &toml::to_string(&table)?)
}

/// Removes a stored provider key. Returns whether one was present.
pub(crate) fn remove_key(provider: &str) -> Result<bool> {
    let path = keys_path().context("no config directory")?;
    if !path.exists() {
        return Ok(false);
    }
    let _lock = crate::tasks::FileLock::acquire(&path.with_extension("lock"), "removing a provider key")?;
    let mut table: toml::Table = fs::read_to_string(&path).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
    let removed = table.remove(provider).is_some();
    if removed {
        write_private(&path, &toml::to_string(&table)?)?;
    }
    Ok(removed)
}

pub(crate) fn remove_migrated_key(provider: &str, expected: &str) -> Result<()> {
    let path = keys_path().context("no config directory")?;
    remove_matching_key(&path, provider, expected)
}

fn remove_matching_key(path: &Path, provider: &str, expected: &str) -> Result<()> {
    let _lock = crate::tasks::FileLock::acquire(&path.with_extension("lock"), "migrating a provider key")?;
    let mut table: toml::Table = fs::read_to_string(path)?.parse().map_err(|_| anyhow::anyhow!("invalid legacy key file"))?;
    anyhow::ensure!(table.get(provider).and_then(toml::Value::as_str) == Some(expected), "legacy key changed");
    table.remove(provider);
    write_private(path, &toml::to_string(&table)?)
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn migration_removes_only_the_credential_that_was_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys.toml");
        let original = "openai = 'old'\nanthropic = 'other'\n";
        write_private(&path, original).unwrap();
        assert!(remove_matching_key(&path, "openai", "changed").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        remove_matching_key(&path, "openai", "old").unwrap();
        let table: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
        assert!(!table.contains_key("openai"));
        assert_eq!(table["anthropic"].as_str(), Some("other"));
    }
}

/// Provider names with a stored key, never the keys themselves.
pub(crate) fn stored_key_providers() -> Vec<String> {
    let Some(path) = keys_path() else { return Vec::new() };
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    text.parse::<toml::Table>().ok().map(|t| t.keys().cloned().collect()).unwrap_or_default()
}

/// Writes a file only the user can read, atomically and durably.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<()> {
    crate::snapshot::durable_write(path, text.as_bytes(), Some(0o600))
}

/// Lists model ids; a successful list proves the endpoint, protocol and key without spending tokens.
async fn models(http: &reqwest::Client, provider: &str, base: &str, key: Option<&str>) -> Result<Vec<String>> {
    let base = base.trim_end_matches('/');
    let mut req = if provider == "anthropic" {
        http.get(format!("{base}/v1/models?limit=100")).header("x-api-key", key.unwrap_or("")).header("anthropic-version", "2023-06-01")
    } else {
        http.get(format!("{base}/models"))
    };
    if provider != "anthropic"
        && let Some(k) = key
    {
        req = req.bearer_auth(k);
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    let v: Value = resp.json().await?;
    let mut ids: Vec<String> = v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_string)).collect();
    if provider == "openai" && base.contains("api.openai.com") {
        ids.retain(|m| m.starts_with("gpt-") || m.starts_with('o'));
        ids.sort_by(|a, b| b.cmp(a));
    }
    Ok(ids)
}

fn ask(label: &str, default: &str) -> Result<String> {
    let hint = if default.is_empty() { String::new() } else { format!(" {}", dim(&format!("[{default}]"))) };
    print!("{label}{hint}: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let line = line.trim();
    Ok(if line.is_empty() { default.to_string() } else { line.to_string() })
}

fn choose(label: &str, options: &[String], default: usize) -> Result<usize> {
    println!("{}", paint("1", label));
    for (i, o) in options.iter().enumerate() {
        println!("  {} {o}", if i == default { paint("1", &format!("{}.", i + 1)) } else { dim(&format!("{}.", i + 1)) });
    }
    loop {
        let a = ask("Choose", &(default + 1).to_string())?;
        match a.parse::<usize>() {
            Ok(n) if (1..=options.len()).contains(&n) => {
                println!();
                return Ok(n - 1);
            }
            _ => println!("{}", dim(&format!("enter 1-{}", options.len()))),
        }
    }
}

/// Reads a line without echoing it.
fn secret(label: &str) -> Result<String> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
    print!("{label}: ");
    std::io::stdout().flush()?;
    crossterm::terminal::enable_raw_mode()?;
    let mut s = String::new();
    let result = loop {
        let Ok(Event::Key(k)) = read() else { continue };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        match k.code {
            KeyCode::Enter => break Ok(s.trim().to_string()),
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break Err(anyhow::anyhow!("setup cancelled")),
            KeyCode::Backspace => {
                s.pop();
            }
            KeyCode::Char(c) => s.push(c),
            _ => {}
        }
    };
    crossterm::terminal::disable_raw_mode()?;
    println!("{}", dim(if result.as_ref().is_ok_and(|k| !k.is_empty()) { "(hidden)" } else { "" }));
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn picks_the_strongest_listed_model() {
        let s = |v: &[&str]| v.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        assert_eq!(super::best("anthropic", &s(&["claude-haiku-5-5", crate::config::DEFAULT_CLAUDE])), crate::config::DEFAULT_CLAUDE);
        assert_eq!(super::best("anthropic", &s(&["claude-haiku-4-5", "claude-sonnet-4-6"])), "claude-sonnet-4-6");
        assert_eq!(super::best("openai", &s(&["gpt-5-mini", "gpt-5.2", "o3"])), "gpt-5.2");
        assert_eq!(super::best("openai", &[]), "gpt-5");
    }
}
