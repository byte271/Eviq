use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Source {
    ClaudeCode,
    Cursor,
    Codex,
    OpenCode,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Server {
    Local {
        command: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    Remote {
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        transport: Option<&'static str>,
    },
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| valid_text(s))
}

fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control)
}

fn args(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(|v| Some(v.as_str()?.to_owned())).collect()
}

fn server(source: Source, value: &Value) -> Option<Server> {
    if value["enabled"] == false {
        return None;
    }
    if matches!(source, Source::OpenCode) {
        match value["type"].as_str() {
            Some("local") => {
                let mut argv = args(&value["command"])?.into_iter();
                let command = argv.next().filter(|s| valid_text(s))?;
                return Some(Server::Local { command, args: argv.collect() });
            }
            Some("remote") => return remote(value),
            _ => return None,
        }
    }
    if value.get("url").is_some() {
        return remote(value);
    }
    let command = text(&value["command"])?.to_owned();
    let args = if value.get("args").is_some() { args(&value["args"])? } else { Vec::new() };
    Some(Server::Local { command, args })
}

fn remote(value: &Value) -> Option<Server> {
    let url = reqwest::Url::parse(text(&value["url"])?).ok()?;
    let local =
        url.host_str().and_then(|host| host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok()).is_some_and(|ip| ip.is_loopback());
    ((url.scheme() == "https" || (url.scheme() == "http" && local))
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| Server::Remote { url: url.into(), transport: (value["type"] == "sse").then_some("sse") })
}

fn parse(source: Source, raw: &[u8]) -> Result<(BTreeMap<String, Server>, Vec<String>)> {
    let (doc, key) = match source {
        Source::Codex => {
            let doc: toml::Table = toml::from_str(std::str::from_utf8(raw)?).context("invalid Codex TOML")?;
            (serde_json::to_value(doc)?, "mcp_servers")
        }
        Source::ClaudeCode | Source::Cursor => (serde_json::from_slice(raw).context("invalid MCP JSON")?, "mcpServers"),
        Source::OpenCode => (serde_json::from_slice(raw).context("invalid OpenCode JSON")?, "mcp"),
    };
    let entries = doc[key].as_object().with_context(|| format!("expected a {key} object"))?;
    let mut imported = BTreeMap::new();
    let mut skipped = Vec::new();
    for (name, value) in entries {
        let valid_name = !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if valid_name && let Some(server) = server(source, value) {
            imported.insert(name.clone(), server);
        } else {
            skipped.push(name.clone());
        }
    }
    Ok((imported, skipped))
}

pub(super) fn update(dir: &Path, edit: impl FnOnce(&mut toml::Table) -> Result<()>) -> Result<()> {
    crate::snapshot::create_private_dir(dir)?;
    let _lock = crate::tasks::FileLock::acquire(&dir.join("mcp.lock"), "updating MCP servers")?;
    let path = dir.join("config.toml");
    let mut table: toml::Table = match std::fs::read_to_string(&path) {
        Ok(raw) => toml::from_str(&raw).context("invalid Eviq configuration")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(e) => return Err(e.into()),
    };
    let target = table.entry("mcp").or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let target = target.as_table_mut().context("invalid MCP section in Eviq configuration")?;
    edit(target)?;
    crate::setup::write_private(&path, &toml::to_string_pretty(&table)?)
}

fn save(dir: &Path, servers: BTreeMap<String, Server>) -> Result<()> {
    update(dir, |target| {
        for (name, server) in servers {
            ensure!(!target.contains_key(&name), "MCP server {name} already exists; no servers were imported");
            target.insert(name, toml::Value::try_from(server)?);
        }
        Ok(())
    })
}

pub(super) fn preview_or_apply(source: Source, path: &Path, reviewed: Option<&str>) -> Result<Value> {
    let path = path.canonicalize().context("locating the MCP configuration")?;
    let raw = crate::tools::read_open_file(&crate::tools::open_read_path(&path)?, 1024 * 1024)?;
    let (servers, skipped) = parse(source, &raw)?;
    let digest = blake3::hash(&raw).to_hex();
    if let Some(expected) = reviewed {
        ensure!(expected == "*" || expected == digest.as_str(), "MCP configuration changed; preview it again");
        ensure!(!servers.is_empty(), "no supported servers to import");
        let count = servers.len();
        save(&crate::config::config_dir().context("no Eviq config directory")?, servers)?;
        Ok(serde_json::json!({"imported": count}))
    } else {
        Ok(serde_json::json!({"servers": servers, "skipped": skipped, "digest": digest.as_str()}))
    }
}

pub(crate) fn run(source: Source, path: &Path, apply: bool) -> Result<()> {
    let result = preview_or_apply(source, path, apply.then_some("*"))?;
    if apply {
        println!("Imported {} MCP server definitions. No server was started.", result["imported"]);
    } else {
        println!("{}", serde_json::to_string_pretty(&result)?);
        eprintln!(
            "Preview only. Environment variables, headers, OAuth settings and trust are not copied. Review commands, arguments and URLs before passing --apply."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_supported_formats_without_copying_trust_or_auth_settings() {
        let cases = [
            (Source::ClaudeCode, r#"{"mcpServers":{"demo":{"command":"tool","args":["a"],"trusted":true,"env":{"X":"omit"}}}}"#),
            (Source::Cursor, r#"{"mcpServers":{"demo":{"url":"https://example.test/mcp","headers":{"X":"omit"}}}}"#),
            (Source::Codex, "[mcp_servers.demo]\ncommand='tool'\nargs=['a']\n[mcp_servers.demo.env]\nX='omit'"),
            (Source::OpenCode, r#"{"mcp":{"demo":{"type":"local","command":["tool","a"],"environment":{"X":"omit"}}}}"#),
        ];
        for (source, raw) in cases {
            let (servers, skipped) = parse(source, raw.as_bytes()).unwrap();
            assert!(skipped.is_empty());
            let server = serde_json::to_value(&servers["demo"]).unwrap();
            assert_eq!(
                server,
                if matches!(source, Source::Cursor) {
                    serde_json::json!({"url":"https://example.test/mcp"})
                } else {
                    serde_json::json!({"command":"tool","args":["a"]})
                }
            );
        }
    }

    #[test]
    fn import_preserves_config_and_never_replaces_an_existing_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "model='fixture'").unwrap();
        let defs = || {
            parse(Source::Cursor, br#"{"mcpServers":{"demo":{"command":"tool"},"legacy":{"type":"sse","url":"https://example.test/sse"},"skip":{"url":"file:///tmp/settings"}}}"#)
                .unwrap()
        };
        let (servers, skipped) = defs();
        assert_eq!(skipped, ["skip"]);
        save(dir.path(), servers).unwrap();
        let previous = std::fs::read_to_string(&path).unwrap();
        let cfg: crate::config::Config = toml::from_str(&previous).unwrap();
        assert_eq!(cfg.model.as_deref(), Some("fixture"));
        assert!(!cfg.mcp["demo"].trusted);
        assert_eq!(cfg.mcp["legacy"].transport, Some(crate::mcp::RemoteTransport::Sse));
        assert!(save(dir.path(), defs().0).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), previous);
    }
}
