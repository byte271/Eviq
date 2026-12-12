use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Client, ServerConfig, import};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Request {
    List,
    Test { name: String },
    Trust { name: String, trusted: bool },
    Tool { name: String, tool: String, enabled: bool },
    Import { source: import::Source, file: PathBuf, digest: Option<String> },
}

fn update(dir: &Path, name: &str, request: Request) -> Result<()> {
    import::update(dir, |target| {
        let entry = target.get_mut(name).and_then(toml::Value::as_table_mut).context("unknown MCP server")?;
        let config: ServerConfig = toml::Value::Table(entry.clone()).try_into()?;
        match request {
            Request::Trust { trusted, .. } => {
                entry.insert("trusted".into(), trusted.into());
            }
            Request::Tool { tool, enabled, .. } => {
                ensure!(!tool.is_empty() && tool.len() <= 512 && !tool.chars().any(char::is_control), "invalid MCP tool name");
                let mut disabled = config.disabled_tools;
                if enabled {
                    disabled.remove(&tool);
                } else {
                    disabled.insert(tool);
                }
                entry.insert("disabled_tools".into(), toml::Value::try_from(disabled)?);
            }
            _ => unreachable!(),
        }
        Ok(())
    })
}

pub(crate) async fn run(root: &Path, request: Request) -> Result<Value> {
    use crate::config::{Config, config_dir};
    match request {
        Request::List => Ok(json!({"servers": Config::load()?.mcp.iter().map(|(name, cfg)| json!({
            "name": name, "remote": cfg.url.is_some(), "trusted": cfg.trusted, "disabled": cfg.disabled_tools
        })).collect::<Vec<_>>()})),
        Request::Test { name } => {
            let config = Config::load()?;
            let cfg = config.mcp.get(&name).context("unknown MCP server")?;
            let test = async {
                let client = Client::start(&name, cfg, root, "").await?;
                client.tools(cfg, true).await
            };
            let tools = tokio::time::timeout(Duration::from_secs(15), test)
                .await
                .context("MCP connection test timed out")?
                .context("Could not initialize the MCP server and list its tools")?;
            Ok(json!({"tools": tools.iter().map(|tool| &tool.remote).collect::<Vec<_>>()}))
        }
        Request::Import { source, file, digest } => {
            if let Some(digest) = &digest {
                ensure!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()), "invalid review digest");
            }
            import::preview_or_apply(source, &file, digest.as_deref())
        }
        request @ (Request::Trust { .. } | Request::Tool { .. }) => {
            let name = match &request {
                Request::Trust { name, .. } | Request::Tool { name, .. } => name.clone(),
                _ => unreachable!(),
            };
            update(&config_dir().context("no Eviq config directory")?, &name, request)?;
            Ok(json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_exact_tools_and_trust_without_touching_server_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mcp.fixture]\ncommand='fixture'\nargs=['test']\ndisabled_tools=['write']\n").unwrap();
        let name = String::from("fixture");
        update(dir.path(), &name, Request::Trust { name: name.clone(), trusted: true }).unwrap();
        update(dir.path(), &name, Request::Tool { name: name.clone(), tool: "Read".into(), enabled: false }).unwrap();
        update(dir.path(), &name, Request::Tool { name: name.clone(), tool: "write".into(), enabled: true }).unwrap();
        let cfg: crate::config::Config = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let server = &cfg.mcp[&name];
        assert_eq!(server.command, "fixture");
        assert_eq!(server.args, ["test"]);
        assert!(server.trusted);
        assert_eq!(server.disabled_tools.iter().map(String::as_str).collect::<Vec<_>>(), ["Read"]);
    }
}
