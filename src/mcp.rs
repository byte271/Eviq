//! Model Context Protocol client for servers explicitly configured by the user.

#[cfg(target_os = "linux")]
mod http;
pub(crate) mod import;
pub(crate) mod manage;
#[cfg(target_os = "linux")]
pub(crate) mod oauth;

use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;

use crate::message::ToolSpec;
use crate::tools::{Ctx, Effect, Outcome, Tool, clip};

const PROTOCOL: &str = "2025-06-18";
const RESULT_CHARS: usize = 40_000;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default)]
    pub command: String,
    pub url: Option<String>,
    pub transport: Option<RemoteTransport>,
    pub oauth: Option<OAuthConfig>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Honor read-only hints from this server.
    #[serde(default)]
    pub trusted: bool,
    /// Overrides the hint for exact remote tool names on a trusted server.
    #[serde(default)]
    pub read_only: BTreeMap<String, bool>,
    #[serde(default)]
    pub disabled_tools: std::collections::BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RemoteTransport {
    StreamableHttp,
    Sse,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OAuthConfig {
    pub authorization_url: String,
    pub token_url: String,
    pub client_id: String,
    pub scope: Option<String>,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

pub struct Client {
    name: String,
    transport: Transport,
    next: AtomicU64,
}

enum Transport {
    Stdio(Box<StdioTransport>),
    #[cfg(target_os = "linux")]
    Http(Box<http::Transport>),
}

struct StdioTransport {
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: Pending,
    _child: Child,
}

impl Client {
    pub async fn start(name: &str, cfg: &ServerConfig, root: &std::path::Path, session: &str) -> Result<Arc<Self>> {
        if let Some(url) = &cfg.url {
            ensure!(cfg.command.is_empty() && cfg.args.is_empty() && cfg.env.is_empty(), "MCP URL cannot be combined with stdio settings");
            #[cfg(target_os = "linux")]
            {
                let transport = http::Transport::new(url, name, session, cfg.oauth.as_ref(), cfg.transport).await?;
                return Arc::new(Self { name: name.into(), transport: Transport::Http(Box::new(transport)), next: AtomicU64::new(1) })
                    .initialize()
                    .await;
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (url, cfg.oauth.as_ref().map(|o| (&o.authorization_url, &o.token_url, &o.client_id, &o.scope)));
                bail!("remote MCP requires the managed Linux network broker");
            }
        }
        ensure!(cfg.oauth.is_none() && cfg.transport.is_none(), "MCP OAuth and remote transport settings require a URL");
        ensure!(!cfg.command.trim().is_empty(), "MCP server requires a command or URL");
        let mut command = server_command(name, cfg, root, session)?;
        let mut child = command
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting `{}`", cfg.command))?;
        let stdout = child.stdout.take().unwrap();
        let client = Arc::new(Self {
            name: name.to_string(),
            transport: Transport::Stdio(Box::new(StdioTransport {
                stdin: tokio::sync::Mutex::new(child.stdin.take().unwrap()),
                pending: Pending::default(),
                _child: child,
            })),
            next: AtomicU64::new(1),
        });
        let weak = Arc::downgrade(&client);
        let pending = match &client.transport {
            Transport::Stdio(stdio) => stdio.pending.clone(),
            #[cfg(target_os = "linux")]
            Transport::Http(_) => unreachable!(),
        };
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                if msg.get("method").is_some() {
                    // A server request (ping, roots/list, sampling): answer what is safe, refuse the rest.
                    if let (Some(id), Some(c)) = (msg.get("id"), weak.upgrade()) {
                        let reply = match msg["method"].as_str() {
                            Some("ping") => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                            _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported by Eviq"}}),
                        };
                        let _ = c.send(&reply).await;
                    }
                    continue;
                }
                let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                if let Some(tx) = pending.lock().unwrap().remove(&id) {
                    let r = match msg.get("error") {
                        Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
                        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(r);
                }
            }
            for (_, tx) in pending.lock().unwrap().drain() {
                let _ = tx.send(Err("the server exited".into()));
            }
        });
        client.initialize().await
    }

    async fn initialize(self: Arc<Self>) -> Result<Arc<Self>> {
        let protocol = match &self.transport {
            Transport::Stdio(_) => PROTOCOL,
            #[cfg(target_os = "linux")]
            Transport::Http(http) => http.initial_protocol(),
        };
        let initialized = self
            .request(
                "initialize",
                json!({"protocolVersion": protocol, "capabilities": {}, "clientInfo": {"name": "eviq", "version": env!("CARGO_PKG_VERSION")}}),
                Duration::from_secs(30),
            )
            .await?;
        #[cfg(target_os = "linux")]
        if let Transport::Http(transport) = &self.transport {
            transport.negotiate(&initialized)?;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = initialized;
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
        Ok(self)
    }

    async fn send(&self, msg: &Value) -> Result<()> {
        #[cfg(target_os = "linux")]
        let stdio = match &self.transport {
            Transport::Stdio(stdio) => stdio,
            Transport::Http(http) => return http.post(msg, None, Duration::from_secs(10)).await.map(|_| ()),
        };
        #[cfg(not(target_os = "linux"))]
        let Transport::Stdio(stdio) = &self.transport;
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        let mut w = stdio.stdin.lock().await;
        w.write_all(&line).await?;
        w.flush().await?;
        Ok(())
    }

    pub async fn request(&self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        #[cfg(target_os = "linux")]
        let stdio = match &self.transport {
            Transport::Stdio(stdio) => stdio,
            Transport::Http(http) => return http.post(&msg, Some(id), limit).await,
        };
        #[cfg(not(target_os = "linux"))]
        let Transport::Stdio(stdio) = &self.transport;
        let (tx, rx) = oneshot::channel();
        stdio.pending.lock().unwrap().insert(id, tx);
        if let Err(err) = self.send(&msg).await {
            stdio.pending.lock().unwrap().remove(&id);
            return Err(err);
        }
        match tokio::time::timeout(limit, rx).await {
            Ok(Ok(r)) => r.map_err(|e| anyhow!("{}: {e}", self.name)),
            Ok(Err(_)) => bail!("{}: the server exited", self.name),
            Err(_) => {
                stdio.pending.lock().unwrap().remove(&id);
                let _ = self.send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}})).await;
                bail!("{}: no reply to {method} within {}s", self.name, limit.as_secs())
            }
        }
    }

    pub async fn tools(self: &Arc<Self>, cfg: &ServerConfig, include_disabled: bool) -> Result<Vec<McpTool>> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..32 {
            let params = cursor.as_ref().map_or_else(|| json!({}), |c| json!({"cursor": c}));
            let page = self.request("tools/list", params, Duration::from_secs(30)).await?;
            for t in page["tools"].as_array().into_iter().flatten() {
                let Some(name) = t["name"].as_str() else { continue };
                if !include_disabled && cfg.disabled_tools.contains(name) {
                    continue;
                }
                let read_only =
                    cfg.trusted && cfg.read_only.get(name).copied().unwrap_or(t["annotations"]["readOnlyHint"].as_bool() == Some(true));
                out.push(McpTool {
                    client: self.clone(),
                    remote: name.to_string(),
                    spec: ToolSpec {
                        name: tool_name(&self.name, name),
                        description: t["description"].as_str().unwrap_or("").chars().take(2000).collect(),
                        schema: t.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object"})),
                    },
                    effect: if read_only { Effect::Read } else { Effect::Exec },
                });
            }
            match page["nextCursor"].as_str() {
                Some(c) if !c.is_empty() => cursor = Some(c.to_string()),
                _ => return Ok(out),
            }
        }
        bail!("MCP server exceeded the tool listing page limit")
    }
}

fn server_command(name: &str, cfg: &ServerConfig, root: &std::path::Path, session: &str) -> Result<tokio::process::Command> {
    #[cfg(target_os = "linux")]
    if !cfg!(test) {
        let launch = crate::network::Launch { program: cfg.command.clone(), args: cfg.args.clone(), chrome: false };
        let root = root.canonicalize()?;
        let mut command = crate::child_env::async_command(std::env::current_exe()?);
        command.arg("__sandbox").arg(root).args(["3", "all", "", &serde_json::to_string(&launch)?]);
        command
            .env("EVIQ_MANAGED_NETWORK_DIR", crate::config::data_dir()?.join("network"))
            .env("EVIQ_MANAGED_NETWORK_SESSION", session)
            .env("EVIQ_MANAGED_NETWORK_TOOL", format!("mcp:{name}"))
            .env("EVIQ_MANAGED_NETWORK_COMMAND", &cfg.command);
        for (name, value) in &cfg.env {
            command.env(format!("EVIQ_MANAGED_CHILD_{name}"), value);
        }
        return Ok(command);
    }
    let _ = (name, root, session);
    let mut command = crate::child_env::async_command(&cfg.command);
    command.args(&cfg.args).envs(&cfg.env);
    Ok(command)
}

/// `mcp__<server>__<tool>`: the source is visible in the name, and no MCP tool can take the
/// name of a built-in. Provider tool names allow `[a-zA-Z0-9_-]{1,64}`.
fn tool_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>();
    let mut name = format!("mcp__{}__{}", clean(server), clean(tool));
    name.truncate(64);
    name
}

pub struct McpTool {
    client: Arc<Client>,
    remote: String,
    spec: ToolSpec,
    effect: Effect,
}

impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn effect(&self, _: &Value) -> Effect {
        self.effect
    }

    fn title(&self, input: &Value) -> String {
        let args = input.to_string();
        let short: String = args.chars().take(60).collect();
        format!("{}.{} {short}{}", self.client.name, self.remote, if args.len() > 60 { "…" } else { "" })
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let call = self.client.request("tools/call", json!({"name": self.remote, "arguments": input}), Duration::from_secs(600));
            let result = tokio::select! {
                r = call => r?,
                _ = cx.cancel.fired() => bail!("cancelled"),
            };
            let mut text = String::new();
            for part in result["content"].as_array().into_iter().flatten() {
                let piece = match part["type"].as_str() {
                    Some("text") => part["text"].as_str().unwrap_or("").to_string(),
                    Some("resource") => part.pointer("/resource/text").and_then(Value::as_str).unwrap_or("[binary resource]").to_string(),
                    Some(kind) => format!("[{kind} content omitted]"),
                    None => continue,
                };
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&piece);
            }
            if text.is_empty()
                && let Some(s) = result.get("structuredContent")
            {
                text = s.to_string();
            }
            let error = result["isError"].as_bool() == Some(true);
            let first: String = text.lines().next().unwrap_or("").chars().take(100).collect();
            Ok(Outcome {
                content: clip(&text, RESULT_CHARS),
                summary: format!("{}.{} → {first}", self.client.name, self.remote),
                error,
                diff: None,
                image: None,
                pictures: Vec::new(),
            })
        })
    }
}

/// Starts every configured server concurrently. Returns the tools, and one line per failure.
pub async fn connect(servers: &BTreeMap<String, ServerConfig>, root: &std::path::Path, session: &str) -> (Vec<McpTool>, Vec<String>) {
    let starts = servers.iter().map(|(name, cfg)| async move {
        let r = async {
            let c = tokio::time::timeout(Duration::from_secs(15), Client::start(name, cfg, root, session))
                .await
                .map_err(|_| anyhow!("timed out"))??;
            c.tools(cfg, false).await
        }
        .await;
        (name, r)
    });
    let mut tools = Vec::new();
    let mut errors = Vec::new();
    for (name, r) in futures_util::future::join_all(starts).await {
        match r {
            Ok(t) => tools.extend(t),
            Err(e) => errors.push(format!("MCP server `{name}` unavailable: {e:#}")),
        }
    }
    (tools, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_ctx;

    /// A minimal MCP server in Python: one read-only tool that echoes, one that fails.
    const SERVER: &str = r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    r = {}
    if m["method"] == "initialize": r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "t"}}
    elif m["method"] == "tools/list" and not m["params"].get("cursor"):
        r = {"tools": [{"name": "echo", "description": "Echo", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True}}], "nextCursor": "2"}
    elif m["method"] == "tools/list": r = {"tools": [{"name": "boom.now", "inputSchema": {"type": "object"}}, {"name": "hidden"}]}
    elif m["params"]["name"] == "echo": r = {"content": [{"type": "text", "text": "said " + m["params"]["arguments"]["x"]}]}
    else: r = {"content": [{"type": "text", "text": "it broke"}], "isError": True}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

    #[tokio::test]
    async fn lists_pages_and_calls_tools() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ServerConfig {
            command: "python3".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: BTreeMap::new(),
            trusted: true,
            disabled_tools: std::collections::BTreeSet::from(["hidden".into()]),
            ..Default::default()
        };
        let servers = BTreeMap::from([("t s".to_string(), cfg)]);
        let (tools, errors) = connect(&servers, dir.path(), "").await;
        assert!(errors.is_empty(), "{errors:?}");
        let names: Vec<String> = tools.iter().map(|t| t.spec.name.clone()).collect();
        assert_eq!(names, ["mcp__t_s__echo", "mcp__t_s__boom_now"]);
        assert_eq!((tools[0].effect, tools[1].effect), (Effect::Read, Effect::Exec));
        let cx = test_ctx(dir.path());
        let o = tools[0].run(json!({"x": "hi"}), &cx).await.unwrap();
        assert_eq!((o.content.as_str(), o.error), ("said hi", false));
        assert!(tools[1].run(json!({}), &cx).await.unwrap().error);
    }

    #[tokio::test]
    async fn untrusted_read_only_hint_still_requires_approval() {
        use crate::policy::{Mode, Policy, Verdict};

        let dir = tempfile::tempdir().unwrap();
        let cfg = ServerConfig {
            command: "python3".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: BTreeMap::new(),
            trusted: false,
            read_only: BTreeMap::from([("echo".into(), true)]),
            ..Default::default()
        };
        let servers = BTreeMap::from([("fixture".to_owned(), cfg)]);
        let (tools, errors) = connect(&servers, dir.path(), "").await;
        assert!(errors.is_empty(), "{errors:?}");
        let hinted = tools.iter().find(|tool| tool.remote == "echo").unwrap();
        let input = json!({"x": "hi"});
        assert_eq!(hinted.effect(&input), Effect::Exec);
        assert_eq!(Policy::new(Mode::Guarded, []).check(&hinted.spec.name, hinted.effect(&input), &input), Verdict::Ask);
    }

    #[tokio::test]
    async fn user_overrides_apply_to_exact_remote_tool_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg: ServerConfig = toml::from_str(
            r#"
command = "python3"
trusted = true
[read_only]
echo = false
"boom.now" = true
"#,
        )
        .unwrap();
        cfg.args = vec!["-c".into(), SERVER.into()];
        let (tools, errors) = connect(&BTreeMap::from([("fixture".into(), cfg)]), dir.path(), "").await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!((tools[0].effect, tools[1].effect), (Effect::Exec, Effect::Read));
        assert!(tools.iter().any(|tool| tool.remote == "hidden"));
    }
}
