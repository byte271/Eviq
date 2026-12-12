//! One project, one phone. Each start creates a fresh identity and revokes the old link.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
#[cfg(not(target_os = "macos"))]
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
use std::{io, net::Ipv4Addr, sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, State};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{Mutex, mpsc, watch},
    time::{Instant, timeout},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

const PORT: u16 = 48129;
const LIFETIME: Duration = Duration::from_secs(180);
const MAX_FRAME: usize = 2_000_000;

// Use the system Bonjour responder on macOS so Network.framework also sees local registrations.
#[cfg(target_os = "macos")]
struct Advertisement {
    _service: astro_dnssd::RegisteredDnsService,
}

#[cfg(target_os = "macos")]
impl Advertisement {
    fn start(host: Ipv4Addr, name: &str, pin: &str) -> io::Result<Self> {
        let index = if_addrs::get_if_addrs()?
            .into_iter()
            .find(|iface| iface.ip() == host)
            .and_then(|iface| iface.index)
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        let service = astro_dnssd::DNSServiceBuilder::new("_eviq._tcp", PORT)
            .with_interface_index(index)
            .with_domain("local.")
            .with_name(name)
            .with_key_value("ip".into(), host.to_string())
            .with_key_value("pin".into(), pin.into())
            .register()
            .map_err(io::Error::other)?;
        Ok(Self { _service: service })
    }
}

#[cfg(not(target_os = "macos"))]
struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

#[cfg(not(target_os = "macos"))]
impl Advertisement {
    fn start(host: Ipv4Addr, name: &str, pin: &str) -> mdns_sd::Result<Self> {
        let address = host.to_string();
        let txt = [("ip", address.as_str()), ("pin", pin)];
        let service = ServiceInfo::new("_eviq._tcp.local.", name, &format!("{name}.local."), address.as_str(), PORT, &txt[..])?;
        let ad = Self { daemon: ServiceDaemon::new()?, fullname: service.get_fullname().into() };
        ad.daemon.disable_interface(IfKind::All)?;
        ad.daemon.enable_interface(IfKind::Addr(host.into()))?;
        ad.daemon.register(service)?;
        Ok(ad)
    }
}

#[cfg(not(target_os = "macos"))]
impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

fn shared_address(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])
}

fn local_peer(host: Ipv4Addr, mask: Ipv4Addr, peer: Ipv4Addr) -> bool {
    host.is_private() && peer.is_private() && !mask.is_unspecified() && (host & mask) == (peer & mask)
}

#[test]
fn pairing_requires_the_same_private_subnet() {
    let host = Ipv4Addr::new(192, 168, 2, 5);
    let mask = Ipv4Addr::new(255, 255, 254, 0);
    assert!(local_peer(host, mask, Ipv4Addr::new(192, 168, 3, 8)));
    assert!(!local_peer(host, mask, Ipv4Addr::new(192, 168, 4, 8)));
    assert!(!local_peer(host, Ipv4Addr::UNSPECIFIED, host));
    let tail = Ipv4Addr::new(100, 72, 1, 3);
    assert!(shared_address(tail));
    assert!(!local_peer(tail, mask, tail));
}

#[derive(Default)]
pub struct Remote(Mutex<Option<Link>>);

struct Link {
    id: String,
    states: watch::Sender<String>,
    confirm: mpsc::Sender<(String, bool)>,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tauri::command]
pub fn addresses() -> Result<Vec<Ipv4Addr>, String> {
    let mut list: Vec<_> = if_addrs::get_if_addrs()
        .map_err(|_| "Could not read network addresses.")?
        .into_iter()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(ip) if ip.is_private() || shared_address(ip) => Some(ip),
            _ => None,
        })
        .collect();
    list.sort();
    list.dedup();
    Ok(list)
}

#[tauri::command]
pub async fn unpair(remote: State<'_, Remote>) -> Result<(), String> {
    *remote.0.lock().await = None;
    Ok(())
}

#[tauri::command]
pub async fn publish(remote: State<'_, Remote>, id: String, snapshot: String) -> Result<(), String> {
    if snapshot.len() > MAX_FRAME || snapshot.contains('\n') {
        return Err("Remote update too large.".into());
    }
    if let Some(link) = remote.0.lock().await.as_ref().filter(|link| link.id == id) {
        link.states.send_replace(snapshot + "\n");
    }
    Ok(())
}

#[tauri::command]
pub async fn confirm_phone(remote: State<'_, Remote>, id: String, request: String, allow: bool) -> Result<(), String> {
    if let Some(link) = remote.0.lock().await.as_ref().filter(|link| link.id == id) {
        link.confirm.try_send((request, allow)).map_err(|_| "Request expired.")?;
    }
    Ok(())
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).map_err(|_| io::Error::other("Randomness unavailable"))?;
    Ok(bytes)
}

struct Identity {
    accept: TlsAcceptor,
    pin: String,
    code: String,
    invite: String,
    token: String,
}

impl Identity {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let key = rcgen::generate_simple_self_signed(vec!["eviq.local".into()])?;
        let hash = digest::digest(&digest::SHA256, key.cert.der().as_ref());
        let config = ServerConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider()))
            .with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![key.cert.der().clone()], PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into())?;
        Ok(Self {
            accept: TlsAcceptor::from(Arc::new(config)),
            pin: B64.encode(hash),
            code: format!("{:08}", u32::from_be_bytes(random()?) % 100_000_000),
            invite: B64.encode(random::<32>()?),
            token: B64.encode(random::<32>()?),
        })
    }
}

#[tauri::command]
pub async fn pair(remote: State<'_, Remote>, app: AppHandle, host: Ipv4Addr, tailscale: Option<Ipv4Addr>) -> Result<Value, String> {
    let mask = if_addrs::get_if_addrs()
        .map_err(|_| "Could not read network addresses.")?
        .into_iter()
        .find_map(|iface| match iface.addr {
            if_addrs::IfAddr::V4(addr) if addr.ip == host && host.is_private() => Some(addr.netmask),
            _ => None,
        })
        .ok_or("Connect to a local network to pair.")?;
    if let Some(ip) = tailscale
        && (!shared_address(ip) || !addresses()?.contains(&ip))
    {
        return Err("Check your Tailscale connection.".into());
    }
    let mut guard = remote.0.lock().await;
    *guard = None;
    let listener = TcpListener::bind((host, PORT)).await.map_err(|_| "Cannot listen on this address. Check port 48129.")?;
    let secondary = match tailscale {
        Some(ip) => Some(TcpListener::bind((ip, PORT)).await.map_err(|_| "Cannot listen on Tailscale.")?),
        None => None,
    };
    let identity = Identity::new().map_err(|_| "Could not start a secure connection.")?;
    let qr =
        qrcode::QrCode::new(format!("eviq:1:{host}:{}:{}", identity.pin, identity.invite)).map_err(|_| "Could not create pairing code.")?;
    let id = B64.encode(random::<16>().map_err(|_| "Could not create link.")?);
    let name = format!("Eviq-{}", &id[..6]);
    let ad = Advertisement::start(host, &name, &identity.pin).ok();
    let result = json!({"id":id,"host":host,"code":identity.code, "name": name, "discoverable":ad.is_some(),
        "pixels":qr.to_colors().iter().map(|c| *c == qrcode::Color::Dark).collect::<Vec<_>>()});
    let (states, rx) = watch::channel(String::new());
    let (confirm, replies) = mpsc::channel(2);
    let generation = id.clone();
    let task = tauri::async_runtime::spawn(async move {
        let emit = |event: Value| {
            let _ = app.emit("phone", json!({"id":generation,"event":event}));
        };
        let network = Network { listener, host, mask, secondary, ad };
        serve(network, identity, rx, replies, &emit).await;
        emit(json!({"type":"expired"}));
    });
    *guard = Some(Link { id, states, confirm, task });
    Ok(result)
}

// Four-byte big endian length on phone requests. Read in a dedicated loop so a state
// change can never cancel a half-consumed frame. Responses are newline-delimited JSON.
async fn read(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Value> {
    let size = stream.read_u32().await? as usize;
    if size == 0 || size > 64_000 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; size];
    stream.read_exact(&mut data).await?;
    Ok(serde_json::from_slice(&data)?)
}

struct Network {
    listener: TcpListener,
    host: Ipv4Addr,
    mask: Ipv4Addr,
    secondary: Option<TcpListener>,
    ad: Option<Advertisement>,
}

impl Network {
    async fn accept(&self, paired: bool) -> io::Result<tokio::net::TcpStream> {
        loop {
            let (socket, peer) = if let Some(secondary) = &self.secondary {
                tokio::select! {
                    result = secondary.accept() => {
                        let (socket, _) = result?;
                        if paired { return Ok(socket); }
                        continue;
                    }
                    result = self.listener.accept() => result?,
                }
            } else {
                self.listener.accept().await?
            };
            if matches!(peer.ip(), std::net::IpAddr::V4(ip) if local_peer(self.host, self.mask, ip)) {
                return Ok(socket);
            }
        }
    }
}

async fn serve(
    mut network: Network,
    identity: Identity,
    mut states: watch::Receiver<String>,
    mut replies: mpsc::Receiver<(String, bool)>,
    emit: impl Fn(Value),
) {
    let expiry = Instant::now() + LIFETIME;
    let mut paired = false;
    let mut attempts = 0;
    loop {
        let window = if paired { Duration::from_secs(86_400) } else { expiry.saturating_duration_since(Instant::now()) };
        if window.is_zero() || (!paired && attempts >= 5) {
            return;
        }
        let Ok(Ok(socket)) = timeout(window, network.accept(paired)).await else { return };
        let _ = socket.set_nodelay(true);
        let Ok(Ok((mut stream, hello))) = timeout(Duration::from_secs(6), async {
            let mut stream = identity.accept.accept(socket).await?;
            let hello = read(&mut stream).await?;
            io::Result::Ok((stream, hello))
        })
        .await
        else {
            continue;
        };
        if paired {
            if hello["token"] != identity.token {
                continue;
            }
        } else {
            if Instant::now() >= expiry {
                return;
            }
            if hello["invite"] != identity.invite {
                attempts += 1;
                if hello["code"] != identity.code {
                    if hello["feedback"] == "1" {
                        let _ = stream.write_all(b"{\"type\":\"invalid_code\"}\n").await;
                    }
                    continue;
                }
                let request = attempts.to_string();
                // Both displays derive this number independently from the live TLS channel.
                let Ok(bytes) = stream.get_ref().1.export_keying_material([0u8; 4], b"EXPORTER-Eviq", None) else { continue };
                let check = format!("{:06}", u32::from_be_bytes(bytes) % 1_000_000);
                if hello["feedback"] == "1" && stream.write_all(b"{\"type\":\"verify\"}\n").await.is_err() {
                    continue;
                }
                emit(json!({"type":"confirm","request":request,"check":check}));
                let confirmation = async {
                    while let Some((key, answer)) = replies.recv().await {
                        if key == request {
                            return answer;
                        }
                    }
                    false
                };
                // A phone can cancel and immediately try a different pairing method.
                let mut unexpected = [0u8; 1];
                let accepted = tokio::select! {
                    _ = stream.read(&mut unexpected) => false,
                    _ = tokio::time::sleep_until(expiry) => false,
                    result = timeout(Duration::from_secs(40), confirmation) => result.unwrap_or(false),
                };
                emit(json!({"type":"dismiss"}));
                if !accepted || Instant::now() >= expiry {
                    continue;
                }
            }
        }
        let tailscale = network.secondary.as_ref().and_then(|socket| socket.local_addr().ok()).map(|addr| addr.ip());
        let welcome = json!({"type":"paired","token":identity.token,"tailscale":tailscale}).to_string() + "\n";
        if stream.write_all(welcome.as_bytes()).await.is_err() {
            continue;
        }
        paired = true;
        network.ad = None;
        emit(json!({"type":"online"}));
        states.mark_changed();
        let (mut reader, mut writer) = tokio::io::split(stream);
        let requests = async {
            loop {
                let Ok(Ok(command)) = timeout(Duration::from_secs(26), read(&mut reader)).await else { break };
                if command["type"] != "ping" {
                    emit(json!({"type":"command","command":command}));
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        };
        let updates = async {
            loop {
                let payload = match timeout(Duration::from_secs(10), states.changed()).await {
                    Ok(Ok(())) => states.borrow_and_update().clone(),
                    Ok(Err(_)) => break,
                    Err(_) => "{\"type\":\"ping\"}\n".to_owned(),
                };
                if !matches!(timeout(Duration::from_secs(10), writer.write_all(payload.as_bytes())).await, Ok(Ok(()))) {
                    break;
                }
            }
        };
        tokio::select! { _ = requests => {}, _ = updates => {} }
        emit(json!({"type":"offline"}));
    }
}
