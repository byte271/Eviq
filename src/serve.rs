//! `eviq serve`: drive this workspace's agent from another device (the desktop app, the iOS app,
//! `curl`). It always serves plain HTTP on 127.0.0.1; `--lan` adds a TLS 1.3 listener on every
//! interface, using a self-signed certificate that clients pin by its SHA-256 fingerprint (carried
//! in the pairing link). Every request must carry the bearer token stored in
//! `~/.config/eviq/remote.token` (mode 0600). Nothing is relayed through a third party; there is no
//! account.
//!
//! `GET /` is the web app (no data, so no token); everything under `/api` needs the token.
//!
//! API (JSON over HTTP/1.1):
//! - `GET  /api/state`      workspace, model, mode, whether a prompt is running
//! - `GET  /api/events`     server-sent events: agent events (`text` arrives as streamed deltas), `approval` and `question` requests,
//!   `replied`, `interrupted`, `busy`, `done`, `error`; recent events are replayed to late joiners
//! - `POST /api/prompt`     `{"text": "..."}`; 409 while another prompt runs
//! - `POST /api/reply`      `{"id": N, "answer": "once"|"always"|"deny"}` or `{"id": N, "answers": [...]}`
//! - `POST /api/interrupt`  stop the running prompt
//! - `POST /api/model`      `{"model": "..."}` switches the model between prompts (409 while busy)
//! - `GET  /api/pair`       `{"link": "eviq://pair?...", "code": hex}` with `--lan`; `code` is the
//!   scannable pairing code (see `paircode`), absent when the address is not IPv4

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Method, Request, Response, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::agent::{Agent, Approval, Event, Host, Question};
use crate::cancel::Cancel;

type Body = BoxBody<Bytes, Infallible>;

const REPLAY: usize = 1000;
const MAX_BODY: usize = 1 << 20;

struct Shared {
    token: String,
    pair: Option<Value>,
    info: Value,
    events: broadcast::Sender<Bytes>,
    recent: Mutex<VecDeque<Bytes>>,
    pending: Mutex<HashMap<u64, (ReplyKind, oneshot::Sender<Value>)>>,
    next: AtomicU64,
    active: Mutex<Active>,
    model: Mutex<String>,
    prompts: mpsc::Sender<Job>,
}

impl Shared {
    fn emit(&self, v: Value) {
        let line = frame(v);
        let mut recent = self.recent.lock().unwrap();
        if recent.len() == REPLAY {
            recent.pop_front();
        }
        recent.push_back(line.clone());
        let _ = self.events.send(line);
    }

    /// Publishes a request and blocks this worker until a client replies or the prompt is interrupted.
    fn request(&self, mut v: Value, kind: ReplyKind) -> Option<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let task = self.active.lock().unwrap();
            if !matches!(&*task, Active::Prompt(c) if !c.is_fired()) {
                return None;
            }
            self.pending.lock().unwrap().insert(id, (kind, tx));
            v["id"] = json!(id);
            self.emit(v);
        }
        tokio::task::block_in_place(|| rx.blocking_recv().ok())
    }

    fn enqueue(&self, job: Job) -> Response<Body> {
        let mut active = self.active.lock().unwrap();
        if !matches!(*active, Active::Idle) {
            return reply(StatusCode::CONFLICT, json!({"error":"a task is already running"}));
        }
        *active = match &job {
            Job::Prompt(text, c) => {
                self.emit(json!({"type":"busy","prompt":text}));
                Active::Prompt(c.clone())
            }
            Job::Model(_) => Active::Model,
        };
        if self.prompts.try_send(job).is_err() {
            *active = Active::Idle;
            self.emit(json!({"type":"error","text":"Worker is unavailable."}));
            return reply(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"worker is unavailable"}));
        }
        reply(StatusCode::ACCEPTED, json!({"ok":true}))
    }

    fn state(&self, active: &Active) -> Value {
        let mut v = self.info.clone();
        v["busy"] = json!(matches!(active, Active::Prompt(_)));
        v["model"] = json!(*self.model.lock().unwrap());
        v["can_pair"] = json!(self.pair.is_some());
        v["stream_ready"] = json!(true);
        v
    }

    fn finish(&self, event: Value) {
        let mut active = self.active.lock().unwrap();
        self.emit(event);
        *active = Active::Idle;
    }
}

enum Active {
    Idle,
    Prompt(Cancel),
    Model,
}

enum ReplyKind {
    Approval,
    Questions(usize),
}

impl ReplyKind {
    fn accepts(&self, input: &Value) -> bool {
        match self {
            Self::Approval => matches!(input["answer"].as_str(), Some("once" | "always" | "deny")) && input.get("answers").is_none(),
            Self::Questions(n) => {
                input.get("answer").is_none()
                    && input["answers"].as_array().is_some_and(|answers| answers.len() == *n && answers.iter().all(Value::is_string))
            }
        }
    }
}

struct Remote(Arc<Shared>);

impl Host for Remote {
    fn event(&mut self, e: Event) {
        self.0.emit(match e {
            Event::Result { id, title, outcome } => {
                let diff = outcome.diff.map(|d| {
                    let preview = if d.before.len() + d.after.len() > 256 * 1024 {
                        "Open the file locally to review this large change.".into()
                    } else {
                        let (before, after) = (crate::redact::redact(&d.before), crate::redact::redact(&d.after));
                        let diff = similar::TextDiff::configure().timeout(Duration::from_millis(80)).diff_lines(&before, &after);
                        crate::tools::clip(&diff.unified_diff().context_radius(2).to_string(), 8_000)
                    };
                    json!({"path":d.path,"preview":preview})
                });
                json!({"type":"result","id":id,"title":title,"outcome":{"summary":outcome.summary,"error":outcome.error,"diff":diff}})
            }
            _ => serde_json::to_value(e).expect("agent events serialize as JSON"),
        });
    }

    fn approve(&mut self, tool: &str, title: &str, input: &Value) -> Approval {
        let Some(reply) = self.0.request(json!({"type": "approval", "tool": tool, "title": title, "input": input}), ReplyKind::Approval)
        else {
            return Approval::Deny("the user interrupted".into());
        };
        match reply["answer"].as_str() {
            Some("once") => Approval::Once,
            Some("always") => Approval::Always,
            _ => Approval::Deny(reply["reason"].as_str().unwrap_or("").into()),
        }
    }

    fn ask(&mut self, questions: &[Question]) -> Option<Vec<String>> {
        let reply = self.0.request(json!({"type": "question", "questions": questions}), ReplyKind::Questions(questions.len()))?;
        serde_json::from_value(reply.get("answers")?.clone()).ok()
    }
}

/// Loads the token, creating it on first use (or with `rotate`).
pub fn token(config_dir: &Path, rotate: bool) -> Result<String> {
    let path = config_dir.join("remote.token");
    if !rotate
        && let Ok(t) = std::fs::read_to_string(&path)
        && t.trim().len() >= 32
    {
        return Ok(t.trim().to_string());
    }
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
    let t: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(config_dir)?;
    crate::setup::write_private(&path, &t)?;
    Ok(t)
}

/// The LAN listener's certificate, created on first use and kept in the config directory.
pub struct Tls {
    pub acceptor: tokio_rustls::TlsAcceptor,
    /// Base64url SHA-256 of the certificate's DER encoding.
    pub fingerprint: String,
}

pub fn tls(config_dir: &Path, rotate: bool) -> Result<Tls> {
    use tokio_rustls::rustls::pki_types::pem::PemObject;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let (cert_path, key_path) = (config_dir.join("remote-cert.pem"), config_dir.join("remote-key.pem"));
    if rotate || !cert_path.exists() || !key_path.exists() {
        let made = rcgen::generate_simple_self_signed(vec!["eviq.local".to_string()])?;
        std::fs::create_dir_all(config_dir)?;
        crate::setup::write_private(&key_path, &made.signing_key.serialize_pem())?;
        crate::setup::write_private(&cert_path, &made.cert.pem())?;
    }
    let cert = CertificateDer::from_pem_file(&cert_path).map_err(|e| anyhow::anyhow!("{}: {e}", cert_path.display()))?;
    let key = PrivateKeyDer::from_pem_file(&key_path).map_err(|e| anyhow::anyhow!("{}: {e}", key_path.display()))?;
    let fingerprint = fingerprint(&cert);
    let config = tokio_rustls::rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert], key)?;
    Ok(Tls { acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(config)), fingerprint })
}

pub fn fingerprint(der: &[u8]) -> String {
    use base64::Engine;
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.as_ref())
}

/// Keeps the system from sleeping while the server runs; the display may still turn off. The
/// helper watches this process and exits with it, even after a crash. `None` when the platform
/// has no supported mechanism.
pub fn stay_awake() -> Option<std::process::Child> {
    use std::process::{Command, Stdio};
    let pid = std::process::id().to_string();
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("caffeinate");
        c.args(["-i", "-w", &pid]);
        c
    } else if cfg!(target_os = "linux") {
        let mut c = Command::new("systemd-inhibit");
        c.args(["--what=sleep", "--who=Eviq", "--why=eviq serve is waiting for tasks", "--mode=block", "sh", "-c"])
            .arg(format!("while kill -0 {pid} 2>/dev/null; do sleep 15; done"));
        c
    } else {
        return None;
    };
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    // A refused inhibitor (e.g. polkit denies it outside a desktop login) exits at once.
    std::thread::sleep(Duration::from_millis(300));
    match child.try_wait() {
        Ok(None) => Some(child),
        _ => None,
    }
}

/// This machine's address on its default route, found without sending a packet.
pub fn lan_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
}

enum Job {
    Prompt(String, Cancel),
    Model(String),
}

/// Serves until the process is stopped. Prompts run here, on the caller's task; connections are
/// handled on spawned tasks. `lan` is a TLS listener plus the pairing link that pins it.
pub async fn run(
    mut agent: Agent,
    local: TcpListener,
    lan: Option<(TcpListener, tokio_rustls::TlsAcceptor, Value)>,
    token: String,
    info: Value,
) -> Result<()> {
    let (prompts, mut queue) = mpsc::channel(1);
    let (lan, pair) = match lan {
        Some((l, acceptor, link)) => (Some((l, acceptor)), Some(link)),
        None => (None, None),
    };
    // A reply still in flight from a previous server must not match a new request.
    // Keep IDs exactly representable by browser clients.
    let mut seed = [0; 6];
    getrandom::getrandom(&mut seed).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
    let shared = Arc::new(Shared {
        token,
        pair,
        info,
        events: broadcast::channel(256).0,
        recent: Mutex::default(),
        pending: Mutex::default(),
        next: AtomicU64::new(seed.into_iter().fold(0, |id, byte| (id << 8) | u64::from(byte))),
        active: Mutex::new(Active::Idle),
        model: Mutex::new(agent.provider.model_id()),
        prompts,
    });
    let s = shared.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = local.accept().await {
            tokio::spawn(connection(s.clone(), stream));
        }
    });
    if let Some((listener, acceptor)) = lan {
        let s = shared.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (s, acceptor) = (s.clone(), acceptor.clone());
                tokio::spawn(async move {
                    if let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await {
                        connection(s, tls).await;
                    }
                });
            }
        });
    }
    let mut host = Remote(shared.clone());
    while let Some(job) = queue.recv().await {
        let event = match job {
            Job::Prompt(text, cancel) => {
                let stopped = cancel.is_fired();
                agent.use_cancel(cancel);
                match if stopped { Ok(()) } else { agent.prompt(&text, &mut host).await } {
                    Ok(()) => json!({"type":"done"}),
                    Err(e) => json!({"type":"error","text":format!("{e:#}")}),
                }
            }
            Job::Model(m) => {
                match std::sync::Arc::get_mut(&mut agent.provider) {
                    Some(p) => p.set_model(&m),
                    None => shared.emit(json!({"type": "notice", "text": "The model is busy; try again."})),
                }
                let label = agent.provider.model_id();
                *shared.model.lock().unwrap() = label.clone();
                json!({"type":"model","model":label})
            }
        };
        shared.finish(event);
    }
    Ok(())
}

async fn connection<I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static>(s: Arc<Shared>, io: I) {
    let service = hyper::service::service_fn(move |req| handle(s.clone(), req));
    let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(io), service).await;
}

const PAGE: &str = include_str!("../web/index.html");
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; \
img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async fn handle(s: Arc<Shared>, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    if req.method() == Method::GET && req.uri().path() == "/" {
        return Ok(Response::builder()
            .header("content-type", "text/html; charset=utf-8")
            .header("content-security-policy", CSP)
            .header("x-content-type-options", "nosniff")
            .header("referrer-policy", "no-referrer")
            .header("cache-control", "no-store")
            .body(Full::new(Bytes::from_static(PAGE.as_bytes())).boxed())
            .unwrap());
    }
    let authorized = req
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| same(t.as_bytes(), s.token.as_bytes()));
    if !authorized {
        return Ok(reply(StatusCode::UNAUTHORIZED, json!({"error": "missing or wrong bearer token"})));
    }
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return Ok(reply(StatusCode::PAYLOAD_TOO_LARGE, json!({"error": "body too large"}))),
    };
    let input: Value = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap_or(Value::Null) };
    Ok(match (method, path.as_str()) {
        (Method::GET, "/api/state") => reply(StatusCode::OK, s.state(&s.active.lock().unwrap())),
        (Method::GET, "/api/events") => events(&s),
        (Method::GET, "/api/pair") => match &s.pair {
            Some(pair) => reply(StatusCode::OK, pair.clone()),
            None => reply(StatusCode::NOT_FOUND, json!({"error": "start `eviq serve --lan` to pair another device"})),
        },
        (Method::POST, "/api/prompt") => match input["text"].as_str().filter(|t| !t.trim().is_empty()) {
            None => reply(StatusCode::BAD_REQUEST, json!({"error": "`text` is required"})),
            Some(t) => s.enqueue(Job::Prompt(t.to_string(), Cancel::default())),
        },
        (Method::POST, "/api/model") => match input["model"].as_str().map(str::trim).filter(|m| !m.is_empty() && m.len() <= 200) {
            None => reply(StatusCode::BAD_REQUEST, json!({"error": "`model` is required"})),
            Some(m) => s.enqueue(Job::Model(m.to_string())),
        },
        (Method::POST, "/api/reply") => {
            let id = input["id"].as_u64();
            let mut pending = s.pending.lock().unwrap();
            match id.map(|id| pending.entry(id)) {
                Some(std::collections::hash_map::Entry::Occupied(entry)) => {
                    if !entry.get().0.accepts(&input) {
                        return Ok(reply(StatusCode::BAD_REQUEST, json!({"error":"invalid reply for this request"})));
                    }
                    let (_, tx) = entry.remove();
                    s.emit(json!({"type": "replied", "id": id}));
                    let _ = tx.send(input);
                    reply(StatusCode::OK, json!({"ok": true}))
                }
                _ => reply(StatusCode::NOT_FOUND, json!({"error": "no request with that id is waiting"})),
            }
        }
        (Method::POST, "/api/interrupt") => {
            let active = s.active.lock().unwrap();
            if let Active::Prompt(c) = &*active
                && !c.is_fired()
            {
                c.fire();
                s.pending.lock().unwrap().clear();
                s.emit(json!({"type": "interrupted"}));
            }
            reply(StatusCode::OK, json!({"ok": true}))
        }
        _ => reply(StatusCode::NOT_FOUND, json!({"error": "not found"})),
    })
}

fn frame(v: Value) -> Bytes {
    Bytes::from(format!("data: {v}\n\n"))
}

fn events(s: &Shared) -> Response<Body> {
    let (backlog, live) = {
        let active = s.active.lock().unwrap();
        let recent = s.recent.lock().unwrap();
        let mut backlog = recent.clone();
        backlog.push_back(frame(json!({"type":"ready","state":s.state(&active)})));
        (backlog, s.events.subscribe())
    };
    let stream = futures_util::stream::unfold((backlog, live), |(mut backlog, mut live)| async move {
        let chunk = match backlog.pop_front() {
            Some(line) => line,
            None => match tokio::time::timeout(Duration::from_secs(15), live.recv()).await {
                Ok(Ok(line)) => line,
                Ok(Err(_)) => return None, // Reconnect and replay rather than continue with missing events.
                Err(_) => Bytes::from_static(b": ping\n\n"),
            },
        };
        Some((Ok::<_, Infallible>(Frame::data(chunk)), (backlog, live)))
    });
    Response::builder()
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-store")
        .body(StreamBody::new(stream).boxed())
        .unwrap()
}

fn reply(status: StatusCode, v: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header("cache-control", "no-store")
        .body(Full::new(Bytes::from(v.to_string())).boxed())
        .unwrap()
}

/// Constant-time comparison, so the token cannot be guessed byte by byte from response timing.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{agent, tool};
    use crate::model::Block;

    fn event_stream(response: reqwest::Response) -> impl futures_util::Stream<Item = Value> + Unpin {
        use futures_util::StreamExt;
        let mut parser = crate::sse::Parser::default();
        response.bytes_stream().flat_map(move |chunk| {
            futures_util::stream::iter(parser.push(&chunk.unwrap()).into_iter().map(|event| serde_json::from_str(&event.data).unwrap()))
        })
    }

    async fn next_event(events: &mut (impl futures_util::Stream<Item = Value> + Unpin), want: &str) -> Value {
        use futures_util::StreamExt;
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let event = events.next().await.unwrap();
                if event["type"] == want {
                    break event;
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_prompt_approval_and_auth() {
        let dir = tempfile::tempdir().unwrap();
        let turns = vec![
            vec![tool("1", "shell", json!({"command": "echo remote > r.txt"}))],
            vec![Block::Text { text: "Wrote it.".into() }],
            vec![tool("2", "shell", json!({"command": "echo canceled > canceled.txt"}))],
        ];
        let a = agent(dir.path(), turns);
        let ws = dir.path().join("ws");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let client = async move {
            let http = reqwest::Client::new();
            let api = |p: &str| format!("{base}/api/{p}");
            let page = http.get(format!("{base}/")).send().await.unwrap();
            assert!(page.headers()["content-security-policy"].to_str().unwrap().contains("connect-src 'self'"));
            assert!(page.text().await.unwrap().contains("<title>Eviq</title>"));
            assert_eq!(http.get(api("state")).send().await.unwrap().status(), 401);
            assert_eq!(http.get(api("state")).bearer_auth("wrong").send().await.unwrap().status(), 401);
            let state: Value = http.get(api("state")).bearer_auth("t".repeat(64)).send().await.unwrap().json().await.unwrap();
            assert_eq!(state["busy"], false);
            let mut events = event_stream(http.get(api("events")).bearer_auth("t".repeat(64)).send().await.unwrap());
            let sent = http.post(api("prompt")).bearer_auth("t".repeat(64)).json(&json!({"text": "write r.txt"})).send().await.unwrap();
            assert_eq!(sent.status(), 202);
            let again = http.post(api("prompt")).bearer_auth("t".repeat(64)).json(&json!({"text": "again"})).send().await.unwrap();
            assert_eq!(again.status(), 409);
            let ask = next_event(&mut events, "approval").await;
            assert_eq!(ask["tool"], "shell");
            drop(events);
            let mut events = event_stream(http.get(api("events")).bearer_auth("t".repeat(64)).send().await.unwrap());
            assert_eq!(next_event(&mut events, "approval").await["id"], ask["id"]);
            assert_eq!(next_event(&mut events, "ready").await["state"]["busy"], true);
            let reply = |body: Value| http.post(api("reply")).bearer_auth("t".repeat(64)).json(&body).send();
            assert_eq!(reply(json!({"id": ask["id"], "answers": ["yes"]})).await.unwrap().status(), 400);
            assert_eq!(reply(json!({"id": ask["id"], "answer": "maybe"})).await.unwrap().status(), 400);
            assert_eq!(reply(json!({"id": ask["id"], "answer": "once"})).await.unwrap().status(), 200);
            assert_eq!(reply(json!({"id": ask["id"], "answer": "once"})).await.unwrap().status(), 404);
            assert_eq!(next_event(&mut events, "result").await["outcome"]["error"], false);
            next_event(&mut events, "done").await;
            let model = |body: Value| http.post(api("model")).bearer_auth("t".repeat(64)).json(&body).send();
            assert_eq!(model(json!({"model": " "})).await.unwrap().status(), 400);
            assert_eq!(model(json!({"model": "other-model"})).await.unwrap().status(), 202);
            let label = next_event(&mut events, "model").await["model"].as_str().unwrap().to_string();
            let state: Value = http.get(api("state")).bearer_auth("t".repeat(64)).send().await.unwrap().json().await.unwrap();
            assert_eq!(state["model"], label.as_str());
            assert_eq!(state["busy"], false);
            assert_eq!(
                http.post(api("prompt"))
                    .bearer_auth("t".repeat(64))
                    .json(&json!({"text":"start another task"}))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                202
            );
            let pending = next_event(&mut events, "approval").await;
            assert_eq!(model(json!({"model":"not-now"})).await.unwrap().status(), 409);
            assert_eq!(http.post(api("interrupt")).bearer_auth("t".repeat(64)).send().await.unwrap().status(), 200);
            next_event(&mut events, "interrupted").await;
            assert_eq!(reply(json!({"id":pending["id"],"answer":"once"})).await.unwrap().status(), 404);
        };
        let client = tokio::spawn(client);
        tokio::select! {
            r = run(a, listener, None, "t".repeat(64), json!({"workspace": "ws"})) => panic!("server stopped: {r:?}"),
            r = client => r.unwrap(),
        }
        assert_eq!(std::fs::read_to_string(ws.join("r.txt")).unwrap(), "remote\n");
        assert!(!ws.join("canceled.txt").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lan_listener_speaks_tls_with_the_pinned_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let cert = tls(dir.path(), false).unwrap();
        assert_eq!(tls(dir.path(), false).unwrap().fingerprint, cert.fingerprint);
        let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let lan = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = lan.local_addr().unwrap();
        let (pin, cert_pin) = (cert.fingerprint.clone(), cert.fingerprint.clone());
        let client = tokio::spawn(async move {
            let http = reqwest::Client::builder().tls_danger_accept_invalid_certs(true).tls_info(true).build().unwrap();
            let res = http.get(format!("https://{addr}/api/pair")).bearer_auth("t".repeat(64)).send().await.unwrap();
            let der = res.extensions().get::<reqwest::tls::TlsInfo>().unwrap().peer_certificate().unwrap().to_vec();
            assert_eq!(fingerprint(&der), pin);
            let v: Value = res.json().await.unwrap();
            assert_eq!(v["link"], "eviq://pair?test");
            let plain = reqwest::get(format!("http://{addr}/api/state")).await;
            assert!(plain.is_err() || plain.unwrap().status() != 200);
        });
        let a = agent(dir.path(), vec![]);
        tokio::select! {
            r = run(a, local, Some((lan, cert.acceptor, json!({"link": "eviq://pair?test"}))), "t".repeat(64), json!({})) => panic!("{r:?}"),
            r = client => r.unwrap(),
        }
        assert_ne!(super::tls(dir.path(), true).unwrap().fingerprint, cert_pin);
    }

    #[test]
    fn queued_prompt_is_interruptible_before_worker_receives_it() {
        let (tx, mut rx) = mpsc::channel(1);
        let s = Shared {
            token: String::new(),
            pair: None,
            info: json!({}),
            events: broadcast::channel(2).0,
            recent: Mutex::default(),
            pending: Mutex::default(),
            next: AtomicU64::new(1),
            active: Mutex::new(Active::Idle),
            model: Mutex::default(),
            prompts: tx,
        };
        assert_eq!(s.enqueue(Job::Prompt("queued".into(), Cancel::default())).status(), StatusCode::ACCEPTED);
        if let Active::Prompt(c) = &*s.active.lock().unwrap() {
            c.fire();
        } else {
            panic!("no active prompt");
        }
        let Job::Prompt(_, c) = rx.try_recv().unwrap() else {
            panic!("not a prompt");
        };
        assert!(c.is_fired());
        assert!(s.request(json!({}), ReplyKind::Approval).is_none());
    }

    #[test]
    fn question_reply_must_match_the_form() {
        let form = ReplyKind::Questions(2);
        assert!(form.accepts(&json!({"answers":["one",""]})));
        for invalid in [json!({"answers":["one"]}), json!({"answer":"once"}), json!({"answers":[1,""]})] {
            assert!(!form.accepts(&invalid));
        }
    }

    #[test]
    fn tokens_persist_and_rotate() {
        let dir = tempfile::tempdir().unwrap();
        let t = token(dir.path(), false).unwrap();
        assert_eq!(t.len(), 64);
        assert_eq!(token(dir.path(), false).unwrap(), t);
        assert_ne!(token(dir.path(), true).unwrap(), t);
        assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"abc", b"ab"));
    }
}
