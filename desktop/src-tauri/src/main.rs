#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod credentials;
mod remote;
#[cfg(target_os = "linux")]
mod host;
#[cfg(target_os = "linux")]
mod live;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Local,
    Anthropic,
    Openai,
    /// Any server that speaks the OpenAI chat API at an address the user gives.
    Custom,
}

#[derive(Clone, Deserialize)]
struct Connection {
    provider: Provider,
    model: String,
    key: String,
    /// The address of a `Custom` provider's API, up to and including `/v1`.
    #[serde(default)]
    base: String,
}

impl Provider {
    fn credential_name(self) -> Result<&'static str, String> {
        match self {
            Self::Local => Err("Local models do not use API keys.".into()),
            Self::Anthropic => Ok("anthropic"),
            Self::Openai => Ok("openai"),
            Self::Custom => Ok("custom"),
        }
    }
}

struct Turn {
    stdin: ChildStdin,
    cancel: Option<oneshot::Sender<()>>,
    captcha: Option<u64>,
    /// Names this core process in the `services` events it sends, during the turn and after.
    holder: u64,
    #[cfg(target_os = "linux")]
    live_scope: Option<(PathBuf, String)>,
}

#[derive(Default)]
struct Desktop {
    connection: Mutex<Option<Connection>>,
    turn: Mutex<Option<Turn>>,
    allowances: Mutex<BTreeMap<(PathBuf, String), SessionAllowances>>,
    /// Core processes whose turn is over and that stay only to keep a server the agent left
    /// running. Closing one's input ends it, and its servers with it.
    holders: Mutex<BTreeMap<u64, ChildStdin>>,
    next_holder: std::sync::atomic::AtomicU64,
    #[cfg(target_os = "linux")]
    live: live::Live,
    #[cfg(target_os = "linux")]
    host: host::Host,
}

#[derive(Default, Clone, Serialize)]
struct SessionAllowances {
    commands: BTreeSet<String>,
    tools: BTreeSet<String>,
}

impl SessionAllowances {
    fn add(&mut self, event: &Value) {
        self.commands.extend(event["commands"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
        self.tools.extend(event["tools"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
    }
}

impl Connection {
    fn validate(&self) -> Result<(), String> {
        if self.model.is_empty() || self.model.len() > 200 || self.model.chars().any(char::is_whitespace) {
            return Err("Enter a model identifier without spaces.".into());
        }
        let prefix = match self.provider {
            Provider::Local => return Ok(()),
            Provider::Custom => {
                self.endpoint()?;
                return if self.key.len() > 512 || !self.key.bytes().all(|b| b.is_ascii_graphic()) {
                    Err("The API key has characters a key cannot contain.".into())
                } else {
                    Ok(())
                };
            }
            Provider::Anthropic => "sk-ant-",
            Provider::Openai => "sk-",
        };
        if !self.key.starts_with(prefix)
            || self.key.len() <= prefix.len() + 12
            || self.key.len() > 512
            || !self.key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || matches!(self.provider, Provider::Openai) && self.key.starts_with("sk-ant-")
        {
            return Err(format!("This provider expects a key starting with {prefix}."));
        }
        Ok(())
    }

    /// The custom address, accepted only if nothing on the way can read the conversation:
    /// HTTPS anywhere, plain HTTP only to this computer or a private network address.
    fn endpoint(&self) -> Result<reqwest::Url, String> {
        let url = reqwest::Url::parse(self.base.trim()).map_err(|_| "Enter the API address, for example https://openrouter.ai/api/v1.")?;
        if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err("The API address cannot carry a login, a query or a fragment.".into());
        }
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        let private = host == "localhost"
            || host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
                std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
                std::net::IpAddr::V6(ip) => ip.is_loopback(),
            });
        match url.scheme() {
            "https" => Ok(url),
            "http" if private => Ok(url),
            "http" => Err("Plain HTTP is allowed only to this computer or a private network address. Use https.".into()),
            _ => Err("The API address must start with https:// or http://.".into()),
        }
    }

    fn address(&self) -> &str {
        self.base.trim().trim_end_matches('/')
    }

    fn apply(&self, command: &mut Command) {
        for name in ["EVIQ_BASE_URL", "EVIQ_API_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"] {
            command.env_remove(name);
        }
        command.env("EVIQ_MODEL", &self.model);
        match self.provider {
            Provider::Local => command.env("EVIQ_DESKTOP_PROVIDER", "local"),
            Provider::Anthropic => command.env("EVIQ_DESKTOP_PROVIDER", "anthropic").env("EVIQ_API_KEY", &self.key),
            Provider::Openai => command.env("EVIQ_DESKTOP_PROVIDER", "openai").env("EVIQ_API_KEY", &self.key),
            Provider::Custom => {
                if !self.key.is_empty() {
                    command.env("EVIQ_API_KEY", &self.key);
                }
                command.env("EVIQ_DESKTOP_PROVIDER", "custom").env("EVIQ_BASE_URL", self.address())
            }
        };
    }
}

#[tauri::command]
async fn connect(state: State<'_, Desktop>, mut connection: Connection, remember: bool, migrate: bool) -> Result<(), String> {
    let mut active = state.connection.lock().await;
    let hosted = connection.provider.credential_name().ok();
    if let Some(provider) = hosted {
        if migrate {
            if matches!(connection.provider, Provider::Custom) {
                return Err("There is no CLI key to move for a custom address.".into());
            }
            if !remember || !connection.key.is_empty() {
                return Err("Leave the key blank and enable keychain storage to move a legacy key.".into());
            }
            connection.key = credentials::legacy::<Option<String>>(provider, "read", None).await?.ok_or("No stored CLI key was found.")?;
        } else if connection.key.is_empty() {
            let saved = credentials::load(provider).await?;
            connection.key = match connection.provider {
                // A custom server may need no key at all.
                // It is kept with the address it was saved for, and is never sent to another.
                Provider::Custom => custom_key(saved.as_deref().unwrap_or_default(), connection.address()).unwrap_or_default().to_owned(),
                _ => saved.ok_or("Enter an API key; no key is saved for this provider.")?,
            };
        }
    } else {
        connection.key.clear();
    }
    connection.validate()?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| "Could not start the connection test.")?;
    let request = match connection.provider {
        Provider::Local => client.get("http://127.0.0.1:11434/v1/models"),
        Provider::Anthropic => {
            client.get("https://api.anthropic.com/v1/models").header("x-api-key", &connection.key).header("anthropic-version", "2023-06-01")
        }
        Provider::Openai => client.get("https://api.openai.com/v1/models").bearer_auth(&connection.key),
        Provider::Custom => {
            let request = client.get(format!("{}/models", connection.address()));
            if connection.key.is_empty() { request } else { request.bearer_auth(&connection.key) }
        }
    };
    let response = request.send().await.map_err(|_| "Could not connect to the provider.")?;
    if !response.status().is_success() {
        return Err(format!("The provider declined the connection (HTTP {}).", response.status().as_u16()));
    }
    if let Some(provider) = hosted.filter(|_| remember && !connection.key.is_empty()) {
        let kept = match connection.provider {
            Provider::Custom => {
                let saved = credentials::load(provider).await?.unwrap_or_default();
                format!("{}{} {}\n", without_custom_key(&saved, connection.address()), connection.address(), connection.key)
            }
            _ => connection.key.clone(),
        };
        credentials::save(provider, kept, migrate).await?;
        if migrate {
            credentials::legacy::<bool>(provider, "remove", Some(&connection.key))
                .await
                .map_err(|_| "The key is in the OS keychain, but the CLI copy could not be removed. It may have changed.")?;
        }
    }
    *active = Some(connection);
    Ok(())
}

/// Custom keys are kept together, one `address key` line each, so a key is only ever sent to its own address.
fn custom_key<'a>(saved: &'a str, address: &str) -> Option<&'a str> {
    saved.lines().filter_map(|line| line.split_once(' ')).find(|(base, _)| *base == address).map(|(_, key)| key)
}

fn without_custom_key(saved: &str, address: &str) -> String {
    saved.lines().filter(|line| line.split_once(' ').is_some_and(|(base, _)| base != address)).map(|line| format!("{line}\n")).collect()
}

#[tauri::command]
async fn legacy_key_available(provider: Provider) -> Result<bool, String> {
    credentials::legacy(provider.credential_name()?, "status", None).await
}

#[tauri::command]
async fn forget_key(state: State<'_, Desktop>, provider: Provider, base: Option<String>) -> Result<(), String> {
    let mut active = state.connection.lock().await;
    let name = provider.credential_name()?;
    let address = base.as_deref().unwrap_or_default().trim().trim_end_matches('/');
    let rest = match provider {
        Provider::Custom => without_custom_key(&credentials::load(name).await?.unwrap_or_default(), address),
        _ => String::new(),
    };
    if rest.is_empty() {
        credentials::forget(name).await?;
    } else {
        credentials::save(name, rest, false).await?;
    }
    if active.as_ref().is_some_and(|c| {
        c.provider.credential_name().ok() == Some(name) && (!matches!(provider, Provider::Custom) || c.address() == address)
    }) {
        *active = None;
    }
    Ok(())
}

fn project_root(root: &str) -> Result<PathBuf, String> {
    let root = PathBuf::from(root).canonicalize().map_err(|_| "Could not open the project directory.")?;
    if !root.is_dir() {
        return Err("Select a directory for the project.".into());
    }
    Ok(root)
}

fn core(root: &Path) -> Result<Command, String> {
    let mut command = core_sidecar()?;
    command.arg("--dir").arg(root);
    Ok(command)
}

fn core_sidecar() -> Result<Command, String> {
    let mut bin = std::env::current_exe().map_err(|_| "Could not locate the desktop executable.")?;
    bin.set_file_name(if cfg!(windows) { "eviq-core.exe" } else { "eviq-core" });
    let mut command = Command::new(bin);
    command.env("NO_COLOR", "1").kill_on_drop(true);
    // CREATE_NO_WINDOW: the sidecar and the commands it runs get a console with no window.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(target_os = "linux")]
    {
        let parent = std::process::id();
        // Kill the sidecar if this process exits even without unwinding. Eviq's
        // reaper in turn terminates the groups started during the agent turn.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::other("desktop already exited"));
                }
                Ok(())
            });
        }
    }
    Ok(command)
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

#[tauri::command]
async fn host_desktop(app: AppHandle, project: String, session: String, pid: Option<u32>) -> Result<Option<String>, String> {
    #[cfg(target_os = "linux")]
    {
        let state = app.state::<Desktop>();
        let Some(pid) = pid else {
            let root = project_root(&project)?;
            state.host.stop(&app, Some((&root, &session))).await;
            return Ok(None);
        };
        let turn = state.turn.lock().await;
        if turn.is_some() || !valid_session_id(&session) {
            return Err("Select an idle session before enabling real desktop access.".into());
        }
        state.host.enable(&app, project_root(&project)?, session, pid).await.map(Some)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (app, project, session, pid);
        Err("Real desktop accessibility is not available on this platform.".into())
    }
}

#[tauri::command]
async fn host_apps() -> Result<Value, String> {
    #[cfg(target_os = "linux")]
    {
        host::apps().await
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("Working in your real apps is not available on this platform yet.".into())
    }
}

#[tauri::command]
async fn live_desktop(state: State<'_, Desktop>, project: String, session: String, control: Value) -> Result<Value, String> {
    #[cfg(target_os = "linux")]
    {
        let root = project_root(&project)?;
        if !valid_session_id(&session) {
            return Err("Select a session before starting a live desktop.".into());
        }
        let control = serde_json::from_value(control).map_err(|_| "Invalid live desktop control.")?;
        let view = state.live.control(root, session, control).await?;
        serde_json::to_value(view).map_err(|_| "Could not encode live desktop state.".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (state, project, session, control);
        Err("The isolated live desktop is currently available only on Linux.".into())
    }
}

#[tauri::command]
async fn session_data(project: String, session: Option<String>, export_timeline: Option<String>) -> Result<Value, String> {
    let mut command = core(&project_root(&project)?)?;
    command.arg("desktop-session");
    if let Some(id) = session {
        command.arg(id);
    }
    if let Some(path) = export_timeline {
        command.arg("--export-timeline").arg(path);
    }
    let output = command.output().await.map_err(|_| "Could not start the bundled Eviq core.")?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Could not read the session response.".into())
}

#[tauri::command]
async fn ensemble_scan() -> Result<Value, String> {
    let root = std::env::current_dir().map_err(|_| "Could not locate the application directory.")?;
    let mut command = core(&root)?;
    command.arg("desktop-ensemble").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = tokio::time::timeout(std::time::Duration::from_secs(90), command.output())
        .await
        .map_err(|_| "Checking for agents timed out.")?
        .map_err(|_| "Could not start the bundled Eviq core.")?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Could not read the ensemble response.".into())
}

#[tauri::command]
async fn network_data(policy: Option<Value>) -> Result<Value, String> {
    let root = std::env::current_dir().map_err(|_| "Could not locate the application directory.")?;
    let mut command = core(&root)?;
    command.arg("desktop-network").stdout(Stdio::piped()).stderr(Stdio::piped());
    if policy.is_some() {
        command.arg("--update").stdin(Stdio::piped());
    }
    let mut child = command.spawn().map_err(|_| "Could not start the bundled Eviq core.")?;
    if let Some(policy) = policy {
        child
            .stdin
            .take()
            .ok_or("Could not open the rules input.")?
            .write_all(&serde_json::to_vec(&policy).map_err(|_| "Could not encode the rules.")?)
            .await
            .map_err(|_| "Could not send the rules.")?;
    }
    let output = child.wait_with_output().await.map_err(|_| "Could not read the network response.")?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Could not read the network response.".into())
}

#[tauri::command]
async fn mcp_data(state: State<'_, Desktop>, project: Option<String>, request: Value) -> Result<Value, String> {
    let turn = state.turn.lock().await;
    if turn.is_some() {
        return Err("Wait for the current turn to finish.".into());
    }
    let root = match project {
        Some(project) => project_root(&project)?,
        None => std::env::current_dir().map_err(|_| "Could not locate the application directory.")?,
    };
    let mut frame = serde_json::to_vec(&request).map_err(|_| "Could not encode the MCP request.")?;
    frame.push(b'\n');
    if frame.len() > 32_768 {
        return Err("MCP request is too large.".into());
    }
    let mut command = core(&root)?;
    command.arg("desktop-mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|_| "Could not start the bundled Eviq core.")?;
    child.stdin.take().ok_or("Could not open MCP input.")?.write_all(&frame).await.map_err(|_| "Could not send MCP request.")?;
    let output = child.wait_with_output().await.map_err(|_| "Could not read the MCP response.")?;
    if !output.status.success() {
        let error = if request["action"] == "test" {
            "Could not test this MCP server. Check its command or endpoint and your network rules.".into()
        } else {
            String::from_utf8_lossy(&output.stderr).trim().to_owned()
        };
        return Err(error);
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Could not read the MCP response.".into())
}

#[tauri::command]
async fn skill_data(project: Option<String>, request: Value) -> Result<Value, String> {
    let root = match project {
        Some(project) => project_root(&project)?,
        None => std::env::current_dir().map_err(|_| "Could not locate the application directory.")?,
    };
    let mut frame = serde_json::to_vec(&request).map_err(|_| "Could not encode the skill request.")?;
    frame.push(b'\n');
    if frame.len() > 8_192 {
        return Err("Skill request is too large.".into());
    }
    let mut command = core(&root)?;
    command.arg("desktop-skills").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|_| "Could not start the bundled Eviq core.")?;
    child.stdin.take().ok_or("Could not open skill input.")?.write_all(&frame).await.map_err(|_| "Could not send the skill request.")?;
    let output = child.wait_with_output().await.map_err(|_| "Could not read the skill library.")?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Could not read the skill library.".into())
}

#[tauri::command]
async fn workspace_transfer(state: State<'_, Desktop>, project: String, request: Value) -> Result<Value, String> {
    let turn = state.turn.lock().await;
    if turn.is_some() {
        return Err("Wait for the current turn to finish.".into());
    }
    let mut frame = serde_json::to_vec(&request).map_err(|_| "Could not encode the transfer request.")?;
    frame.push(b'\n');
    if frame.len() > 32_768 {
        return Err("Transfer request is too large.".into());
    }
    let mut command = core(&project_root(&project)?)?;
    command.arg("desktop-transfer").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|_| "Could not start the bundled Eviq core.")?;
    child
        .stdin
        .take()
        .ok_or("Could not open the transfer input.")?
        .write_all(&frame)
        .await
        .map_err(|_| "Could not send the transfer request.")?;
    let output = child.wait_with_output().await.map_err(|_| "Could not read the transfer response.")?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Could not read the transfer response.".into())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn send_prompt(
    app: AppHandle,
    project: String,
    session: Option<String>,
    prompt: String,
    ecosystem: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
    ensemble: Option<String>,
    look: Option<std::collections::BTreeMap<String, String>>,
) -> Result<(), String> {
    let look = look.unwrap_or_default();
    if look.len() > 16 || look.iter().any(|(key, value)| key.len() > 16 || value.len() > 16) {
        return Err("Invalid appearance.".into());
    }
    let state = app.state::<Desktop>();
    let mut turn = state.turn.lock().await;
    if turn.is_some() {
        return Err("Wait for the current turn to finish.".into());
    }
    let connection = state.connection.lock().await.clone().ok_or("Connect a model before sending a message.")?;
    if prompt.trim().is_empty() || prompt.len() > 262_144 {
        return Err("Enter a message no longer than 256 KiB.".into());
    }
    let root = project_root(&project)?;
    let mut command = core(&root)?;
    command.args(["--print", "--desktop-json"]);
    if let Some(ecosystem) = ecosystem {
        if !matches!(ecosystem.as_str(), "claude-code" | "codex" | "cursor" | "open-code" | "gemini-cli") {
            return Err("Unknown ecosystem profile.".into());
        }
        command.arg("--ecosystem").arg(ecosystem);
    }
    if let Some(mode) = &mode {
        if !matches!(mode.as_str(), "plan" | "ask" | "guarded" | "go" | "auto" | "full") {
            return Err("Unknown permission mode.".into());
        }
        command.arg("--mode").arg(mode);
    }
    if effort.as_deref().is_some_and(|effort| !matches!(effort, "low" | "medium" | "high" | "xhigh" | "max")) {
        return Err("Unknown thinking depth.".into());
    }
    if let Some(id) = &session {
        if !valid_session_id(id) {
            return Err("Invalid session ID.".into());
        }
        command.arg("--resume").arg(id);
    }
    let allowances = if let Some(id) = &session {
        state.allowances.lock().await.get(&(root.clone(), id.clone())).cloned().unwrap_or_default()
    } else {
        SessionAllowances::default()
    };
    #[cfg(target_os = "linux")]
    let live_scope = match &session {
        Some(id) if state.live.scoped_to(&root, id).await => Some((root.clone(), id.clone())),
        _ => None,
    };
    #[cfg(target_os = "linux")]
    let live_computer = live_scope.is_some();
    #[cfg(not(target_os = "linux"))]
    let live_computer = false;
    #[cfg(target_os = "linux")]
    let host_computer = match &session {
        Some(id) => state.host.scoped_to(&root, id).await,
        None => false,
    };
    #[cfg(not(target_os = "linux"))]
    let host_computer = false;
    connection.apply(&mut command);
    command.env_remove("EVIQ_EFFORT");
    if let Some(effort) = &effort {
        command.env("EVIQ_EFFORT", effort);
    }
    command.env_remove("EVIQ_ENSEMBLE");
    if let Some(ensemble) = ensemble.filter(|ensemble| !ensemble.is_empty()) {
        command.env("EVIQ_ENSEMBLE", ensemble);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not start the bundled Eviq core.")?;
    let mut stdin = child.stdin.take().ok_or("Could not connect to the Eviq core input.")?;
    let mut response = serde_json::to_vec(
        &json!({ "prompt": prompt, "allowances": allowances, "live_computer": live_computer, "host_computer": host_computer, "effort": effort, "look": look }),
    )
    .map_err(|_| "Could not encode the prompt.")?;
    response.push(b'\n');
    stdin.write_all(&response).await.map_err(|_| "The Eviq core closed before receiving the prompt.")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("Could not read the Eviq core output.")?).lines();
    let (cancel, mut cancelled) = oneshot::channel();
    let holder = state.next_holder.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *turn = Some(Turn {
        stdin,
        cancel: Some(cancel),
        captcha: None,
        holder,
        #[cfg(target_os = "linux")]
        live_scope,
    });
    drop(turn);
    tauri::async_runtime::spawn(async move {
        let mut current_session = None;
        let finished = loop {
            tokio::select! {
                _ = &mut cancelled => {
                    let _ = child.kill().await;
                    break "cancelled";
                }
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        if let Ok(event) = serde_json::from_str::<Value>(&line) {
                            match event["type"].as_str() {
                                Some(kind @ ("captcha_start" | "captcha_end")) => {
                                    let active = kind == "captcha_start";
                                    if let Some(turn) = app.state::<Desktop>().turn.lock().await.as_mut() {
                                        turn.captcha = if active { event["id"].as_u64() } else { None };
                                    }
                                    if active {
                                        if let Some(window) = app.get_webview_window("main") {
                                            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
                                        }
                                        #[cfg(target_os = "linux")]
                                        tauri::async_runtime::spawn(async {
                                            let _ = Command::new("/usr/bin/gdbus")
                                                .args(["call", "--session", "--timeout", "3", "--dest", "org.freedesktop.Notifications",
                                                    "--object-path", "/org/freedesktop/Notifications", "--method",
                                                    "org.freedesktop.Notifications.Notify", "Eviq", "0", "", "Eviq",
                                                    "Browser paused for human verification. Open Eviq Live to continue.", "[]", "{}", "8000"])
                                                .stdout(Stdio::null())
                                                .stderr(Stdio::null())
                                                .status()
                                                .await;
                                        });
                                    }
                                    let _ = app.emit("agent", event);
                                }
                                Some("session_allowance") => {
                                    if let Some(id) = &current_session {
                                        app.state::<Desktop>().allowances.lock().await.entry((root.clone(), String::clone(id))).or_default().add(&event);
                                    }
                                }
                                Some("session") => {
                                    current_session = event["id"].as_str().map(str::to_owned);
                                    let _ = app.emit("agent", event);
                                }
                                #[cfg(target_os = "linux")]
                                Some("computer_host_request") if host_computer => {
                                    let state = app.state::<Desktop>();
                                    let reply = state.host.agent(&app, &root, session.as_deref().unwrap_or_default(), &event["input"]).await;
                                    let mut frame = serde_json::to_vec(&reply).unwrap_or_default();
                                    frame.push(b'\n');
                                    if let Some(turn) = state.turn.lock().await.as_mut() {
                                        let _ = turn.stdin.write_all(&frame).await;
                                    }
                                }
                                #[cfg(target_os = "linux")]
                                Some("computer_live_request") if live_computer => {
                                    let state = app.state::<Desktop>();
                                    let reply = state.live.agent(&root, session.as_deref().unwrap_or_default(), event["input"].clone()).await;
                                    let mut frame = serde_json::to_vec(&reply).unwrap_or_default();
                                    frame.push(b'\n');
                                    if let Some(turn) = state.turn.lock().await.as_mut() {
                                        let _ = turn.stdin.write_all(&frame).await;
                                    }
                                }
                                Some("services") => {
                                    let mut event = event;
                                    event["holder"] = json!(holder);
                                    let _ = app.emit("agent", event);
                                }
                                Some("turn_end") => break "held",
                                _ => { let _ = app.emit("agent", event); }
                            }
                        }
                    }
                    _ => break if child.wait().await.is_ok_and(|s| s.success()) { "done" } else { "error" }
                }
            }
        };
        let turn = app.state::<Desktop>().turn.lock().await.take();
        if finished == "held" {
            // The turn is over, but this core keeps a server up. Free the turn and stay with it.
            if let Some(turn) = turn {
                app.state::<Desktop>().holders.lock().await.insert(holder, turn.stdin);
            }
            let _ = app.emit("agent", json!({ "type": "done" }));
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(mut event) = serde_json::from_str::<Value>(&line)
                    && event["type"] == "services"
                {
                    event["holder"] = json!(holder);
                    let _ = app.emit("agent", event);
                }
            }
            app.state::<Desktop>().holders.lock().await.remove(&holder);
            let _ = child.wait().await;
            let _ = app.emit("agent", json!({ "type": "services", "holder": holder, "items": [] }));
            return;
        }
        let _ = app.emit("agent", json!({ "type": "services", "holder": holder, "items": [] }));
        let _ = app.emit("agent", json!({ "type": finished }));
    });
    Ok(())
}

/// Hands a note typed while the agent works to the lead agent. Team conversations are read-only.
#[tauri::command]
async fn steer(state: State<'_, Desktop>, member: Option<u32>, text: String) -> Result<(), String> {
    // Conversations between Eviq and its team members are read-only for the user.
    if member.is_some() {
        return Err("Team conversations are read-only. Tell Eviq instead.".into());
    }
    let text = text.trim();
    if text.is_empty() || text.len() > 8_000 {
        return Err("A note must be between 1 and 8000 bytes.".into());
    }
    let mut line = serde_json::to_vec(&json!({"type": "steer", "member": null, "text": text})).map_err(|_| "Invalid note.")?;
    line.push(b'\n');
    let mut turn = state.turn.lock().await;
    let turn = turn.as_mut().ok_or("Eviq has already finished; send this as a new message.")?;
    turn.stdin.write_all(&line).await.map_err(|_| "The Eviq core stopped listening.".into())
}

/// Stops one background job. `holder` names the core process that owns it.
#[tauri::command]
async fn stop_service(state: State<'_, Desktop>, holder: u64, id: u64) -> Result<(), String> {
    let mut line = serde_json::to_vec(&json!({"type": "stop_service", "id": id})).map_err(|_| "Invalid request.")?;
    line.push(b'\n');
    if let Some(stdin) = state.holders.lock().await.get_mut(&holder) {
        return stdin.write_all(&line).await.map_err(|_| "That process has already stopped.".into());
    }
    match state.turn.lock().await.as_mut() {
        Some(turn) if turn.holder == holder => turn.stdin.write_all(&line).await.map_err(|_| "That process has already stopped.".into()),
        _ => Err("That process has already stopped.".into()),
    }
}

/// Opens a local server Eviq started in the system browser. Only a port is accepted, so the
/// address is always this machine.
#[tauri::command]
fn open_service(app: AppHandle, port: u16) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(format!("http://localhost:{port}"), None::<&str>).map_err(|_| "Could not open the browser.".into())
}

#[tauri::command]
async fn respond(state: State<'_, Desktop>, decision: Value) -> Result<(), String> {
    let mut line = serde_json::to_vec(&decision).map_err(|_| "Invalid response.")?;
    if line.len() > 32_768 {
        return Err("Response is too long.".into());
    }
    line.push(b'\n');
    let mut turn = state.turn.lock().await;
    let turn = turn.as_mut().ok_or("No agent turn is active.")?;
    if turn.captcha.is_some() {
        return Err("Use the Live browser panel to continue human verification.".into());
    }
    turn.stdin.write_all(&line).await.map_err(|_| "The Eviq core stopped listening.".into())
}

#[tauri::command]
async fn captcha_input(state: State<'_, Desktop>, id: u64, control: Value) -> Result<(), String> {
    let mut line =
        serde_json::to_vec(&json!({"type": "captcha_input", "id": id, "control": control})).map_err(|_| "Invalid browser input.")?;
    if line.len() >= 2_048 {
        return Err("Browser input is too long.".into());
    }
    line.push(b'\n');
    let mut slot = state.turn.lock().await;
    let turn = slot.as_mut().filter(|turn| turn.captcha == Some(id)).ok_or("This browser challenge is no longer active.")?;
    turn.stdin.write_all(&line).await.map_err(|_| "The Eviq core stopped listening.".into())
}

#[tauri::command]
async fn stop(app: AppHandle, state: State<'_, Desktop>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    state.host.stop(&app, None).await;
    #[cfg(not(target_os = "linux"))]
    let _ = app;
    let mut turn = state.turn.lock().await;
    if let Some(turn) = turn.as_mut() {
        #[cfg(target_os = "linux")]
        if let Some((root, session)) = &turn.live_scope {
            state.live.stop(root, session).await;
        }
        if let Some(cancel) = turn.cancel.take() {
            let _ = cancel.send(());
        }
    }
    Ok(())
}

/// The checked-out branch, read from `.git/HEAD` without running git.
fn branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).ok()?;
    let name = head.trim().strip_prefix("ref: refs/heads/")?;
    (!name.is_empty() && name.len() <= 200 && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

#[tauri::command]
fn project_entries(project: String, folder: String) -> Result<Vec<Value>, String> {
    let root = project_root(&project)?;
    let path = Path::new(&folder);
    if path.components().any(|part| !matches!(part, std::path::Component::Normal(_))) {
        return Err("Choose a folder inside the project.".into());
    }
    let directory = root.join(path).canonicalize().map_err(|_| "Could not open this folder.")?;
    if !directory.starts_with(&root) {
        return Err("Choose a folder inside the project.".into());
    }
    let mut entries = Vec::new();
    for entry in directory.read_dir().map_err(|_| "Could not list this folder.")?.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let Ok(title) = entry.file_name().into_string() else { continue };
        if (!kind.is_dir() && !kind.is_file()) || title == ".git" || title.contains(['\r', '\n']) {
            continue;
        }
        let value = if folder.is_empty() { title.clone() } else { format!("{folder}/{title}") };
        entries.push(json!({ "title": title, "value": value, "detail": if kind.is_dir() { "Folder" } else { "File" } }));
        if entries.len() == 1000 { break; }
    }
    Ok(entries)
}

#[tauri::command]
async fn project_info(project: String) -> Result<Value, String> {
    let root = project_root(&project)?;
    Ok(serde_json::json!({ "branch": branch(&root), "isolated": cfg!(target_os = "linux") }))
}

#[tauri::command]
fn report_issue(app: AppHandle, version: bool, platform: bool, error: bool) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let mut fields = vec!["What happened?\n\nSteps to reproduce:\n1. ".to_string()];
    if version {
        fields.push(format!("Desktop version: {}", env!("CARGO_PKG_VERSION")));
    }
    if platform {
        fields.push(format!("Platform: {} ({})", std::env::consts::OS, std::env::consts::ARCH));
    }
    if error {
        fields.push("Error category: Desktop could not complete the operation".into());
    }
    let mut url = reqwest::Url::parse("https://github.com/byte271/Eviq/issues/new").expect("constant issue URL");
    url.query_pairs_mut().append_pair("title", "Desktop error").append_pair("body", &fields.join("\n\n"));
    app.opener().open_url(url.as_str(), None::<&str>).map_err(|_| "Could not open GitHub.".into())
}

#[cfg(target_os = "linux")]
fn software_x11_renderer(display: &str, wayland: bool, drm: &Path, dev: &Path) -> bool {
    let local = display.strip_prefix(':').and_then(|display| display.split('.').next());
    if wayland || !local.is_some_and(|display| !display.is_empty() && display.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let Ok(drm) = std::fs::read_dir(drm) else { return false };
    let Ok(dev) = std::fs::read_dir(dev) else { return false };
    drm.into_iter().all(|entry| entry.is_ok_and(|entry| entry.file_name() == "version"))
        && dev.into_iter().all(|entry| {
            entry.is_ok_and(|entry| {
                let name = entry.file_name();
                name != "dri" && !name.to_string_lossy().starts_with("nvidia")
            })
        })
}

fn main() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
        && software_x11_renderer(
            &std::env::var("DISPLAY").unwrap_or_default(),
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
            Path::new("/sys/class/drm"),
            Path::new("/dev"),
        )
    {
        // SAFETY: runs before Tauri initializes the webview or starts worker threads.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
    tauri::Builder::default()
        .manage(Desktop::default())
        .manage(remote::Remote::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        // The window reopens where it was left, at the size it had.
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags({
                    use tauri_plugin_window_state::StateFlags;
                    StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            remote::addresses,
            remote::pair,
            remote::unpair,
            remote::publish,
            remote::confirm_phone,
            connect,
            stop_service,
            open_service,
            legacy_key_available,
            forget_key,
            live_desktop,
            host_desktop,
            host_apps,
            session_data,
            ensemble_scan,
            project_info,
            project_entries,
            network_data,
            mcp_data,
            skill_data,
            workspace_transfer,
            send_prompt,
            captcha_input,
            respond,
            steer,
            stop,
            report_issue
        ])
        .run(tauri::generate_context!())
        .expect("could not start Eviq Desktop");
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn renderer_probe_requires_local_x11_and_gpu_inventory() {
        let missing = Path::new("/eviq-missing-gpu-inventory");
        let devices = Path::new("/dev");
        assert!(!software_x11_renderer(":0", false, missing, devices));
        assert!(!software_x11_renderer("remote:0", false, devices, devices));
        assert!(!software_x11_renderer(":0", true, devices, devices));
        assert!(!software_x11_renderer(":0", false, devices, devices));
    }
}

#[cfg(test)]
mod custom_provider {
    use super::*;

    fn at(base: &str) -> Result<reqwest::Url, String> {
        Connection { provider: Provider::Custom, model: "m".into(), key: String::new(), base: base.into() }.endpoint()
    }

    #[test]
    fn plain_http_reaches_only_this_computer_or_a_private_network() {
        assert!(at("https://openrouter.ai/api/v1").is_ok());
        assert!(at("http://127.0.0.1:1234/v1").is_ok());
        assert!(at("http://localhost:8080/v1").is_ok());
        assert!(at("http://192.168.1.20:8000/v1").is_ok());
        assert!(at("http://[::1]:8080/v1").is_ok());
        assert!(at("http://example.com/v1").is_err());
        assert!(at("http://8.8.8.8/v1").is_err());
        assert!(at("https://user:secret@example.com/v1").is_err());
        assert!(at("https://example.com/v1?key=1").is_err());
        assert!(at("ftp://example.com/v1").is_err());
        assert!(at("").is_err());
    }

    #[test]
    fn a_saved_key_belongs_to_one_address() {
        let saved = "https://a.example/v1 key-a\nhttps://b.example/v1 key-b\n";
        assert_eq!(custom_key(saved, "https://a.example/v1"), Some("key-a"));
        assert_eq!(custom_key(saved, "https://a.example"), None);
        assert_eq!(custom_key(saved, "https://c.example/v1"), None);
        assert_eq!(without_custom_key(saved, "https://a.example/v1"), "https://b.example/v1 key-b\n");
        assert_eq!(without_custom_key(saved, "https://c.example/v1"), saved);
    }
}
