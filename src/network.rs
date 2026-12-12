//! Host-side connection policy and proxy transport. Listeners are private to a tool origin.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

const HANDSHAKE: Duration = Duration::from_secs(8);
const MAX_HEADER: usize = 16 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Policy {
    offline: bool,
    domains: BTreeMap<String, Rule>,
    upstream: Option<Upstream>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Rule {
    Allow,
    Deny,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", content = "address", rename_all = "snake_case")]
enum Upstream {
    Http(SocketAddr),
    Socks5(SocketAddr),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Origin {
    tool: String,
    command: Option<String>,
    session: Option<String>,
}

#[derive(Serialize)]
struct Audit<'a> {
    time_ms: u64,
    id: String,
    origin: &'a Origin,
    host: &'a str,
    ip: Option<IpAddr>,
    port: u16,
    bytes_up: u64,
    bytes_down: u64,
    verdict: &'static str,
}

struct Store {
    dir: PathBuf,
}

impl Store {
    fn open(dir: &Path) -> Result<Self> {
        crate::snapshot::create_private_dir(dir)?;
        let m = fs::symlink_metadata(dir)?;
        ensure!(m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0, "network data directory must be owner-only");
        Ok(Self { dir: dir.to_path_buf() })
    }

    fn private(m: fs::Metadata) -> Result<()> {
        ensure!(
            m.is_file() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0 && m.nlink() == 1,
            "network file must be owner-only"
        );
        Ok(())
    }

    fn policy(&self) -> Result<Policy> {
        let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(self.dir.join("rules.json")) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Policy::default()),
            Err(e) => return Err(e.into()),
        };
        Self::private(file.metadata()?)?;
        let mut raw = Vec::new();
        file.take(65_537).read_to_end(&mut raw)?;
        ensure!(raw.len() <= 65_536, "network rules exceed 64 KiB");
        let policy: Policy = serde_json::from_slice(&raw)?;
        for key in policy.domains.keys() {
            let host = key.strip_prefix("*.").unwrap_or(key);
            ensure!(normalize(host)? == host, "network domain rules must be canonical lowercase host names");
        }
        Ok(policy)
    }

    fn log(&self) -> Result<File> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.dir.join("connections.jsonl"))?;
        Self::private(file.metadata()?)?;
        Ok(file)
    }

    fn recent(&self) -> Result<Vec<serde_json::Value>> {
        let mut file = self.log()?;
        let end = file.metadata()?.len();
        let start = end.saturating_sub(256 * 1024);
        file.seek(SeekFrom::Start(start))?;
        let mut lines = std::io::BufReader::new(file.take(end - start)).lines();
        if start != 0 {
            let _ = lines.next();
        }
        let mut rows = Vec::new();
        for line in lines {
            if let Ok(event) = serde_json::from_str(&line?) {
                rows.push(event);
            }
        }
        let mut seen = std::collections::HashSet::new();
        rows.reverse();
        rows.retain(|row: &serde_json::Value| row["id"].as_str().is_some_and(|id| seen.insert(id.to_owned())));
        rows.truncate(100);
        Ok(rows)
    }
}

pub(crate) fn desktop(input: Option<&str>) -> Result<serde_json::Value> {
    let store = Store::open(&crate::config::data_dir()?.join("network"))?;
    if let Some(input) = input {
        ensure!(input.len() <= 65_536, "network rules exceed 64 KiB");
        let mut policy: Policy = serde_json::from_str(input)?;
        let rules = std::mem::take(&mut policy.domains);
        for (key, rule) in rules {
            let canonical = if let Some(suffix) = key.strip_prefix("*.") { format!("*.{}", normalize(suffix)?) } else { normalize(&key)? };
            ensure!(policy.domains.insert(canonical, rule).is_none(), "duplicate network rule");
        }
        crate::snapshot::atomic_write(&store.dir.join("rules.json"), &serde_json::to_vec_pretty(&policy)?, Some(0o600))?;
    }
    Ok(serde_json::json!({"supported": true, "policy": store.policy()?, "connections": store.recent()?}))
}

impl Audit<'_> {
    fn record(&self, log: &mut File) -> Result<()> {
        let mut line = serde_json::to_vec(self)?;
        line.push(b'\n');
        log.write_all(&line)?;
        Ok(())
    }
}

fn normalize(host: &str) -> Result<String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    ensure!(
        host.len() <= 253
            && host.split('.').all(|part| {
                !part.is_empty()
                    && part.len() <= 63
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }),
        "invalid proxy host"
    );
    Ok(host)
}

fn lookup_rule(policy: &Policy, host: &str) -> Option<Rule> {
    policy
        .domains
        .get(host)
        .copied()
        .or_else(|| host.match_indices('.').find_map(|(i, _)| policy.domains.get(&format!("*{}", &host[i..])).copied()))
}

struct Target {
    host: String,
    port: u16,
}

#[derive(Clone, Copy)]
pub(crate) enum Destinations {
    Managed,
    PublicOnly,
    ConfiguredService,
}

impl Target {
    fn from_authority(authority: &str) -> Result<Self> {
        let (host, port) = authority.rsplit_once(':').context("proxy target must name a port")?;
        let host = host.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or(host);
        let port = port.parse()?;
        ensure!(port != 0, "invalid proxy port");
        Ok(Self { host: normalize(host)?, port })
    }
}

enum Protocol {
    Connect,
    Socks,
    Http(Vec<u8>),
}

async fn http_head(stream: &mut (impl AsyncRead + Unpin), first: Option<u8>) -> Result<Vec<u8>> {
    let mut bytes = first.into_iter().collect::<Vec<_>>();
    while !bytes.ends_with(b"\r\n\r\n") {
        ensure!(bytes.len() < MAX_HEADER, "proxy HTTP headers too large");
        bytes.push(stream.read_u8().await?);
    }
    Ok(bytes)
}

async fn request(client: &mut (impl AsyncRead + AsyncWrite + Unpin), auth: Option<&str>) -> Result<(Target, Protocol)> {
    let first = client.read_u8().await?;
    if first == 5 {
        ensure!(auth.is_none(), "this proxy requires HTTP authentication");
        let n = client.read_u8().await? as usize;
        let mut methods = vec![0; n];
        client.read_exact(&mut methods).await?;
        if !methods.contains(&0) {
            client.write_all(&[5, 255]).await?;
            bail!("proxy requires SOCKS5 no-auth method");
        }
        client.write_all(&[5, 0]).await?;
        let mut header = [0; 4];
        client.read_exact(&mut header).await?;
        ensure!(header[..3] == [5, 1, 0], "only SOCKS5 CONNECT is supported");
        let host = match header[3] {
            1 => {
                let mut raw = [0; 4];
                client.read_exact(&mut raw).await?;
                IpAddr::from(raw).to_string()
            }
            3 => {
                let size = client.read_u8().await? as usize;
                let mut raw = vec![0; size];
                client.read_exact(&mut raw).await?;
                normalize(std::str::from_utf8(&raw)?)?
            }
            4 => {
                let mut raw = [0; 16];
                client.read_exact(&mut raw).await?;
                IpAddr::from(raw).to_string()
            }
            _ => bail!("unknown SOCKS5 address type"),
        };
        let port = client.read_u16().await?;
        ensure!(port != 0, "invalid proxy port");
        return Ok((Target { host, port }, Protocol::Socks));
    }
    let head = http_head(client, Some(first)).await?;
    let text = std::str::from_utf8(&head)?;
    let mut lines = text.split("\r\n");
    let mut start = lines.next().unwrap_or_default().split_ascii_whitespace();
    let (Some(method), Some(destination), Some(version), None) = (start.next(), start.next(), start.next(), start.next()) else {
        bail!("invalid proxy request line");
    };
    ensure!(matches!(version, "HTTP/1.0" | "HTTP/1.1"), "unsupported proxy HTTP version");
    if let Some(auth) = auth {
        ensure!(
            lines.clone().any(|line| line.split_once(':').is_some_and(|(key, value)| {
                key.eq_ignore_ascii_case("proxy-authorization") && same_auth(value.trim().as_bytes(), auth.as_bytes())
            })),
            "proxy authentication required"
        );
    }
    if method == "CONNECT" {
        return Ok((Target::from_authority(destination)?, Protocol::Connect));
    }
    let url = reqwest::Url::parse(destination)?;
    ensure!(
        url.scheme() == "http" && url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "invalid proxy HTTP URL"
    );
    let host = normalize(url.host_str().context("proxy URL has no host")?.trim_matches(['[', ']']))?;
    let mut path = url.path().to_string();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let mut forwarded = format!("{method} {path} {version}\r\nConnection: close\r\n");
    let host_header = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_string(),
    };
    forwarded.push_str(&format!("Host: {host_header}\r\n"));
    for line in lines.take_while(|line| !line.is_empty()) {
        let (key, _) = line.split_once(':').context("invalid proxy HTTP header")?;
        ensure!(!key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'), "invalid proxy HTTP header name");
        if !matches!(key.to_ascii_lowercase().as_str(), "host" | "connection" | "proxy-connection" | "proxy-authorization") {
            forwarded.push_str(line);
            forwarded.push_str("\r\n");
        }
    }
    forwarded.push_str("\r\n");
    Ok((Target { host, port: url.port().unwrap_or(80) }, Protocol::Http(forwarded.into_bytes())))
}

fn same_auth(value: &[u8], expected: &[u8]) -> bool {
    let expected_digest = ring::digest::digest(&ring::digest::SHA256, expected);
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, expected_digest.as_ref());
    let tag = ring::hmac::sign(&key, expected);
    ring::hmac::verify(&key, value, tag.as_ref()).is_ok()
}

impl Protocol {
    async fn reject(&self, client: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
        match self {
            Self::Socks => client.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await,
            Self::Connect | Self::Http(_) => {
                client.write_all(b"HTTP/1.1 403 Eviq Network Blocked\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await
            }
        }
    }
}

async fn connect(ip: SocketAddr, upstream: Option<&Upstream>) -> Result<TcpStream> {
    let Some(upstream) = upstream else { return Ok(TcpStream::connect(ip).await?) };
    let address = match *upstream {
        Upstream::Http(a) | Upstream::Socks5(a) => a,
    };
    let mut remote = TcpStream::connect(address).await.context("configured upstream is unavailable")?;
    match upstream {
        Upstream::Http(_) => {
            remote.write_all(format!("CONNECT {ip} HTTP/1.1\r\nHost: {ip}\r\n\r\n").as_bytes()).await?;
            let head = http_head(&mut remote, None).await?;
            let status = std::str::from_utf8(&head)?.lines().next().unwrap_or_default();
            ensure!(status.split_ascii_whitespace().nth(1) == Some("200"), "upstream denied HTTP CONNECT");
        }
        Upstream::Socks5(_) => {
            remote.write_all(&[5, 1, 0]).await?;
            ensure!(remote.read_u16().await? == 0x0500, "upstream rejected SOCKS5 method");
            let mut msg = vec![5, 1, 0];
            match ip.ip() {
                IpAddr::V4(ip) => {
                    msg.push(1);
                    msg.extend(ip.octets());
                }
                IpAddr::V6(ip) => {
                    msg.push(4);
                    msg.extend(ip.octets());
                }
            }
            msg.extend(ip.port().to_be_bytes());
            remote.write_all(&msg).await?;
            let mut header = [0; 4];
            remote.read_exact(&mut header).await?;
            ensure!(header[..3] == [5, 0, 0], "upstream denied SOCKS5 CONNECT");
            let size = match header[3] {
                1 => 4,
                3 => remote.read_u8().await? as usize,
                4 => 16,
                _ => bail!("invalid upstream SOCKS5 response"),
            };
            remote.read_exact(&mut vec![0; size + 2]).await?;
        }
    }
    Ok(remote)
}

async fn pump(mut read: impl AsyncRead + Unpin, mut write: impl AsyncWrite + Unpin, count: &mut u64) -> std::io::Result<()> {
    let mut buf = [0; 8192];
    loop {
        let n = read.read(&mut buf).await?;
        if n == 0 {
            return write.shutdown().await;
        }
        write_counted(&mut write, &buf[..n], count).await?;
    }
}

async fn write_counted(write: &mut (impl AsyncWrite + Unpin), mut bytes: &[u8], count: &mut u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let n = write.write(bytes).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        *count += n as u64;
        bytes = &bytes[n..];
    }
    Ok(())
}

async fn handle(
    mut client: impl AsyncRead + AsyncWrite + Unpin,
    store: &Store,
    origin: &Origin,
    auth: Option<&str>,
    destinations: Destinations,
) -> Result<()> {
    let (target, protocol) = tokio::time::timeout(HANDSHAKE, request(&mut client, auth)).await??;
    let mut log = store.log()?;
    let mut audit = Audit {
        time_ms: crate::session::now_ns() / 1_000_000,
        id: format!("{}-{}", std::process::id(), crate::session::now_ns()),
        origin,
        host: &target.host,
        port: target.port,
        ip: None,
        bytes_up: 0,
        bytes_down: 0,
        verdict: "pending",
    };
    audit.record(&mut log)?;
    let connection = async {
        let policy = store.policy().map_err(|_| "invalid_policy")?;
        let rule = lookup_rule(&policy, &target.host);
        if policy.offline {
            return Err("offline");
        }
        if rule == Some(Rule::Deny) {
            return Err("denied");
        }
        let lookup = if target.host.parse::<IpAddr>().is_ok() { target.host.clone() } else { format!("{}.", target.host) };
        let addresses: Vec<_> = tokio::net::lookup_host((lookup.as_str(), target.port)).await.map_err(|_| "dns_failed")?.collect();
        if matches!(destinations, Destinations::PublicOnly) && addresses.iter().any(|a| !crate::tools::public_web_ip(a.ip())) {
            return Err("denied_address");
        }
        let address = addresses
            .into_iter()
            .find(|a| {
                matches!(destinations, Destinations::ConfiguredService) || rule == Some(Rule::Allow) || crate::tools::public_web_ip(a.ip())
            })
            .ok_or("denied_address")?;
        audit.ip = Some(address.ip());
        connect(address, policy.upstream.as_ref())
            .await
            .map_err(|_| if policy.upstream.is_some() { "upstream_failed" } else { "connect_failed" })
    };
    let mut remote = match tokio::time::timeout(HANDSHAKE, connection).await {
        Ok(Ok(remote)) => remote,
        failure => {
            audit.verdict = match failure {
                Ok(Err(reason)) => reason,
                _ => "connect_timeout",
            };
            audit.record(&mut log)?;
            protocol.reject(&mut client).await?;
            return Ok(());
        }
    };
    let relay = async {
        match protocol {
            Protocol::Connect => client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?,
            Protocol::Socks => client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?,
            Protocol::Http(head) => write_counted(&mut remote, &head, &mut audit.bytes_up).await?,
        }
        let (a_read, a_write) = tokio::io::split(client);
        let (b_read, b_write) = remote.split();
        tokio::try_join!(pump(a_read, b_write, &mut audit.bytes_up), pump(b_read, a_write, &mut audit.bytes_down))?;
        std::io::Result::Ok(())
    };
    audit.verdict = if relay.await.is_ok() { "allowed" } else { "relay_error" };
    audit.record(&mut log)
}

pub(crate) fn serve(socket: &Path, data_dir: &Path, origin: &str) -> Result<()> {
    let store = std::sync::Arc::new(Store::open(data_dir)?);
    let mut origin: Origin = serde_json::from_str(origin)?;
    origin.command = origin.command.map(|s| crate::redact::redact(&s));
    let origin = std::sync::Arc::new(origin);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async move {
        let listener = UnixListener::bind(socket)?;
        let mut shutdown = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        println!("ready");
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.recv() => break,
                accepted = listener.accept(), if tasks.len() < 64 => {
                    let (stream, _) = accepted?;
                    let (store, origin) = (store.clone(), origin.clone());
                    tasks.spawn(async move { let _ = handle(stream, &store, &origin, None, Destinations::Managed).await; });
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
        drop(listener);
        let _ = tokio::time::timeout(Duration::from_millis(300), async { while tasks.join_next().await.is_some() {} }).await;
        Ok(())
    })
}

pub(crate) struct HttpClient {
    client: reqwest::Client,
    listener: Option<tokio::sync::oneshot::Sender<()>>,
}

impl std::ops::Deref for HttpClient {
    type Target = reqwest::Client;

    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl Drop for HttpClient {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            let _ = listener.send(());
        }
    }
}

pub(crate) async fn http_client(
    builder: reqwest::ClientBuilder,
    tool: &str,
    session: Option<&str>,
    destinations: Destinations,
) -> Result<HttpClient> {
    http_client_at(builder, tool, session, destinations, &crate::config::data_dir()?.join("network")).await
}

pub(crate) async fn http_client_at(
    builder: reqwest::ClientBuilder,
    tool: &str,
    session: Option<&str>,
    destinations: Destinations,
    dir: &Path,
) -> Result<HttpClient> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let store = std::sync::Arc::new(Store::open(dir)?);
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let mut entropy = [0; 32];
    getrandom::getrandom(&mut entropy).map_err(|err| anyhow::anyhow!("creating proxy authentication: {err}"))?;
    let secret = STANDARD.encode(entropy);
    let auth = std::sync::Arc::new(format!("Basic {}", STANDARD.encode(format!("eviq:{secret}"))));
    let client =
        builder.no_proxy().proxy(reqwest::Proxy::all(format!("http://{}", listener.local_addr()?))?.basic_auth("eviq", &secret)).build()?;
    let origin =
        std::sync::Arc::new(Origin { tool: tool.into(), session: session.filter(|s| !s.is_empty()).map(str::to_owned), command: None });
    let (close, mut closed) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = &mut closed => break,
                accepted = listener.accept(), if tasks.len() < 32 => {
                    let Ok((stream, _)) = accepted else { break };
                    let (store, origin, auth) = (store.clone(), origin.clone(), auth.clone());
                    tasks.spawn(async move { let _ = handle(stream, &store, &origin, Some(auth.as_str()), destinations).await; });
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
        drop(listener);
        let _ = tokio::time::timeout(Duration::from_secs(1), async { while tasks.join_next().await.is_some() {} }).await;
    });
    Ok(HttpClient { client, listener: Some(close) })
}

fn monitor_parent(command: &mut Command) {
    let parent = std::process::id();
    // SAFETY: only async-signal-safe syscalls are used between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::other("network supervisor has exited"));
            }
            Ok(())
        });
    }
}

struct Helper(Child);

impl Helper {
    fn launch(mut command: Command) -> Result<(Self, String)> {
        monitor_parent(&mut command);
        let mut helper = Self(command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?);
        let output = helper.0.stdout.take().context("missing network helper readiness pipe")?;
        let mut line = String::new();
        std::io::BufReader::new(output).take(128).read_line(&mut line)?;
        ensure!(!line.is_empty(), "network helper did not start");
        Ok((helper, line.trim().to_owned()))
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // SAFETY: the pid belongs to our unreaped child.
        unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) };
        for _ in 0..40 {
            if self.0.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Launch {
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    pub(crate) chrome: bool,
}

pub(crate) fn supervise(args: &[String]) -> Result<i32> {
    let [root, mode, protect, extra, command] = args else { bail!("invalid managed sandbox arguments") };
    let location = tempfile::Builder::new().prefix("eviq-net-").permissions(fs::Permissions::from_mode(0o700)).tempdir_in("/tmp")?;
    let socket = location.path().join("proxy");
    let data = match std::env::var_os("EVIQ_MANAGED_NETWORK_DIR") {
        Some(path) => PathBuf::from(path),
        None => crate::config::data_dir()?.join("network"),
    };
    let origin = Origin {
        tool: std::env::var("EVIQ_MANAGED_NETWORK_TOOL").unwrap_or_else(|_| "shell".into()),
        command: if mode == "1" {
            Some(crate::redact::redact(command).chars().take(2048).collect())
        } else {
            std::env::var("EVIQ_MANAGED_NETWORK_COMMAND").ok()
        },
        session: std::env::var("EVIQ_MANAGED_NETWORK_SESSION").ok(),
    };
    let exe = std::env::current_exe()?;
    let mut broker = crate::child_env::command(&exe);
    broker.arg("__network-broker").arg(&socket).arg(&data).arg(serde_json::to_string(&origin)?);
    let (_broker, ready) = Helper::launch(broker)?;
    ensure!(ready == "ready", "unexpected network broker response");
    let mut sandbox = crate::child_env::command(exe);
    let isolated = if mode == "1" {
        "2"
    } else if serde_json::from_str::<Launch>(command)?.chrome {
        "chrome"
    } else {
        "4"
    };
    sandbox.arg("__sandbox").args([root.as_str(), isolated, protect, extra, command]).arg(&socket).arg(fs::canonicalize(data)?);
    if mode == "3" {
        sandbox.envs(std::env::vars().filter(|(key, _)| key.starts_with("EVIQ_MANAGED_CHILD_")));
    }
    monitor_parent(&mut sandbox);
    Ok(sandbox.status()?.code().unwrap_or(126))
}

pub(crate) fn bridge(socket: &Path) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let mut shutdown = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        println!("{}", listener.local_addr()?.port());
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.recv() => break,
                accepted = listener.accept(), if tasks.len() < 64 => {
                    let (mut client, _) = accepted?;
                    let socket = socket.to_path_buf();
                    tasks.spawn(async move {
                        if let Ok(mut remote) = UnixStream::connect(socket).await {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
                        }
                    });
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
        drop(listener);
        let _ = tokio::time::timeout(Duration::from_millis(300), async { while tasks.join_next().await.is_some() {} }).await;
        Ok(())
    })
}

/// Brings up the loopback interface of a new network namespace, where it starts down. With it a
/// sandboxed server can be reached from the same sandbox, and still from nowhere else.
pub(crate) fn loopback_up() -> std::io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: socket is checked before becoming an owned descriptor; ifreq contains plain C data.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if fd == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let mut ifr: libc::ifreq = std::mem::zeroed();
        ifr.ifr_name[0] = b'l' as libc::c_char;
        ifr.ifr_name[1] = b'o' as libc::c_char;
        if libc::ioctl(fd.as_raw_fd(), libc::SIOCGIFFLAGS as _, &mut ifr) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        ifr.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
        if libc::ioctl(fd.as_raw_fd(), libc::SIOCSIFFLAGS as _, &mut ifr) == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

pub(crate) fn run_isolated(socket: &Path, input: &str, shell: bool) -> Result<i32> {
    loopback_up()?;
    let mut bridge = crate::child_env::command(std::env::current_exe()?);
    bridge.arg("__network-bridge").arg(socket);
    let (_bridge, port) = Helper::launch(bridge)?;
    let port: u16 = port.parse().context("invalid isolated proxy port")?;
    ensure!(port != 0, "invalid isolated proxy port");
    let proxy = format!("http://127.0.0.1:{port}");
    let mut command = if shell {
        let mut command = crate::child_env::command("bash");
        command.args(["-c", input]);
        command
    } else {
        let launch: Launch = serde_json::from_str(input)?;
        let mut command = crate::child_env::command(launch.program);
        if launch.chrome {
            command.args([format!("--proxy-server={proxy}"), "--proxy-bypass-list=<-loopback>".to_string(), "--disable-quic".into()]);
        }
        command.args(launch.args);
        for (key, value) in std::env::vars() {
            if let Some(name) = key.strip_prefix("EVIQ_MANAGED_CHILD_") {
                command.env(name, value);
            }
        }
        command
    };
    for name in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        command.env(name, &proxy);
    }
    command.env_remove("NO_PROXY").env_remove("no_proxy");
    let mut filter = ipc_filter()?;
    // SAFETY: the pre-exec callback only applies a prebuilt filter via syscall.
    unsafe { command.pre_exec(move || restrict_ipc(&mut filter)) };
    monitor_parent(&mut command);
    Ok(command.status()?.code().unwrap_or(126))
}

fn ipc_filter() -> std::io::Result<Vec<libc::sock_filter>> {
    const LD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const EQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const GE: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
    const AND: u16 = (libc::BPF_ALU | libc::BPF_AND | libc::BPF_K) as u16;
    const RET: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
    const DENY: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
    let arch = if cfg!(target_arch = "x86_64") {
        0xc000_003e
    } else if cfg!(target_arch = "aarch64") {
        0xc000_00b7
    } else {
        return Err(std::io::Error::other("managed network sandbox is unavailable on this architecture"));
    };
    let instruction = |code, k, jt, jf| libc::sock_filter { code, jt, jf, k };
    let mut filter = Vec::with_capacity(32);
    filter.extend([
        instruction(LD, 4, 0, 0),
        instruction(EQ, arch, 1, 0),
        instruction(RET, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
        instruction(LD, 0, 0, 0),
        instruction(GE, 0x4000_0000, 0, 1),
        instruction(RET, DENY, 0, 0),
    ]);
    for syscall in [
        libc::SYS_ptrace,
        libc::SYS_setns,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_pidfd_getfd,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
    ] {
        filter.extend([instruction(EQ, syscall as u32, 0, 1), instruction(RET, DENY, 0, 0)]);
    }
    filter.extend([
        instruction(EQ, libc::SYS_socketpair as u32, 0, 7),
        instruction(LD, 16, 0, 0),
        instruction(EQ, libc::AF_UNIX as u32, 0, 4),
        instruction(LD, 24, 0, 0),
        instruction(AND, !(libc::SOCK_CLOEXEC as u32 | libc::SOCK_NONBLOCK as u32), 0, 0),
        instruction(EQ, libc::SOCK_STREAM as u32, 8, 0),
        instruction(EQ, libc::SOCK_SEQPACKET as u32, 7, 0),
        instruction(RET, DENY, 0, 0),
        instruction(EQ, libc::SYS_socket as u32, 0, 5),
        instruction(LD, 16, 0, 0),
        instruction(EQ, libc::AF_INET as u32, 3, 0),
        instruction(EQ, libc::AF_INET6 as u32, 2, 0),
        instruction(EQ, libc::AF_NETLINK as u32, 1, 0),
        instruction(RET, DENY, 0, 0),
        instruction(RET, libc::SECCOMP_RET_ALLOW, 0, 0),
    ]);
    Ok(filter)
}

fn restrict_ipc(filter: &mut [libc::sock_filter]) -> std::io::Result<()> {
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    // SAFETY: the kernel copies the checked program from a live slice.
    if unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0, &program) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn run_request(rules: &str, request: String) -> (Vec<serde_json::Value>, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("network")).unwrap();
        let mut rules_file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(store.dir.join("rules.json")).unwrap();
        rules_file.write_all(rules.as_bytes()).unwrap();
        let origin = Origin { tool: "shell".into(), command: Some("sample".into()), session: Some("test-session".into()) };
        let (server, mut client) = UnixStream::pair().unwrap();
        let receiver = async {
            client.write_all(request.as_bytes()).await.unwrap();
            client.shutdown().await.unwrap();
            let mut received = Vec::new();
            client.read_to_end(&mut received).await.unwrap();
            received
        };
        let (result, received) = tokio::join!(handle(server, &store, &origin, None, Destinations::Managed), receiver);
        result.unwrap();
        let audit = fs::read_to_string(store.dir.join("connections.jsonl")).unwrap();
        let mode = fs::metadata(store.dir.join("connections.jsonl")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        (audit.lines().map(|row| serde_json::from_str(row).unwrap()).collect(), received)
    }

    #[tokio::test]
    async fn connect_is_attributed_and_counts_wire_bytes() {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = target.local_addr().unwrap();
        let remote = async {
            let (mut socket, _) = target.accept().await.unwrap();
            let mut bytes = Vec::new();
            socket.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"ping");
            socket.write_all(b"pong!").await.unwrap();
        };
        let request = run_request(r#"{"domains":{"127.0.0.1":"allow"}}"#, format!("CONNECT {address} HTTP/1.1\r\n\r\nping"));
        let ((audit, wire), ()) = tokio::join!(request, remote);
        assert!(wire.starts_with(b"HTTP/1.1 200"));
        assert!(wire.ends_with(b"pong!"));
        assert_eq!(audit[0]["verdict"], "pending");
        let final_row = &audit[1];
        assert_eq!(final_row["origin"]["session"], "test-session");
        assert_eq!(final_row["host"], "127.0.0.1");
        assert_eq!(final_row["ip"], "127.0.0.1");
        assert_eq!(final_row["port"], address.port());
        assert_eq!(final_row["bytes_up"], 4);
        assert_eq!(final_row["bytes_down"], 5);
        assert_eq!(final_row["verdict"], "allowed");
    }

    #[tokio::test]
    async fn deny_and_offline_stop_before_dns() {
        for (config, verdict) in
            [(r#"{"domains":{"*.invalid":"deny"}}"#, "denied"), (r#"{"offline":true,"domains":{"fixture.invalid":"allow"}}"#, "offline")]
        {
            let (audit, wire) = run_request(config, "CONNECT Fixture.INVALID.:443 HTTP/1.1\r\n\r\n".into()).await;
            assert!(wire.starts_with(b"HTTP/1.1 403"));
            assert_eq!(audit[1]["verdict"], verdict);
            assert!(audit[1]["ip"].is_null());
        }
    }

    #[tokio::test]
    async fn reqwest_web_requests_use_the_authenticated_broker() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("network")).unwrap();
        crate::snapshot::atomic_write(&store.dir.join("rules.json"), br#"{"offline":true}"#, Some(0o600)).unwrap();
        let client = http_client_at(
            reqwest::Client::builder().timeout(Duration::from_secs(2)),
            "fetch",
            Some("fixture-session"),
            Destinations::PublicOnly,
            &store.dir,
        )
        .await
        .unwrap();
        let reply = client.get("http://no-such-name.invalid/page").send().await.unwrap();
        assert_eq!(reply.status(), reqwest::StatusCode::FORBIDDEN);
        assert!(client.get("https://no-such-name.invalid/page").send().await.is_err());
        let audit = fs::read_to_string(store.dir.join("connections.jsonl")).unwrap();
        let rows: Vec<serde_json::Value> = audit.lines().map(|row| serde_json::from_str(row).unwrap()).collect();
        assert_eq!(rows.len(), 4);
        for row in [1, 3] {
            assert_eq!(rows[row]["verdict"], "offline");
            assert_eq!(rows[row]["origin"]["tool"], "fetch");
            assert_eq!(rows[row]["origin"]["session"], "fixture-session");
        }
    }

    #[tokio::test]
    async fn unavailable_upstream_never_connects_directly() {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = target.local_addr().unwrap();
        let refused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream = refused.local_addr().unwrap();
        drop(refused);
        for kind in ["http", "socks5"] {
            let rules = format!(r#"{{"domains":{{"127.0.0.1":"allow"}},"upstream":{{"kind":"{kind}","address":"{upstream}"}}}}"#);
            let (audit, wire) = run_request(&rules, format!("CONNECT {address} HTTP/1.1\r\n\r\n")).await;
            assert!(wire.starts_with(b"HTTP/1.1 403"));
            assert_eq!(audit[1]["verdict"], "upstream_failed");
        }
        assert!(tokio::time::timeout(Duration::from_millis(50), target.accept()).await.is_err());
    }
}
