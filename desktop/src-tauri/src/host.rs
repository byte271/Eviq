use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Mutex, oneshot, watch};

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Identity(PathBuf, String, u32);

fn identify(pid: u32) -> Result<Identity, String> {
    use std::os::unix::fs::MetadataExt;
    if pid <= 1 {
        return Err("Enter the PID of a running desktop application.".into());
    }
    let base = PathBuf::from(format!("/proc/{pid}"));
    let unavailable = || "The application process is not accessible.".to_string();
    let uid = base.metadata().map_err(|_| unavailable())?.uid();
    if uid != unsafe { libc::getuid() } {
        return Err("Only your own application processes may be permitted.".into());
    }
    let stat = std::fs::read(base.join("stat")).map_err(|_| unavailable())?;
    let stat = String::from_utf8_lossy(&stat);
    let start = stat.rsplit_once(')').and_then(|(_, fields)| fields.split_whitespace().nth(19)).ok_or_else(unavailable)?;
    let exe = std::fs::read_link(base.join("exe")).map_err(|_| unavailable())?;
    if !exe.is_absolute() || exe.to_str().is_none_or(|text| text.chars().any(char::is_control) || text.ends_with(" (deleted)")) {
        return Err("The application executable cannot be identified reliably.".into());
    }
    Ok(Identity(exe, start.into(), uid))
}

struct Grant {
    root: PathBuf,
    session: String,
    pid: u32,
    identity: Identity,
    revoked: watch::Sender<bool>,
}

impl Grant {
    fn belongs_to(&self, root: &Path, session: &str) -> bool {
        self.root == root && self.session == session
    }
}

#[derive(Default)]
pub(super) struct Host(Mutex<Option<Grant>>);

fn visible(window: &WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
}

impl Host {
    pub(super) async fn enable(&self, app: &AppHandle, root: PathBuf, session: String, pid: u32) -> Result<String, String> {
        let identity = identify(pid)?;
        let window = app.get_webview_window("main").ok_or("The indicator window is unavailable.")?;
        let (send, reply) = oneshot::channel();
        app.dialog()
            .message(format!(
                "Allow Eviq to read accessibility labels and invoke actions in:\n{} (PID {pid})\n\n+                 Labels may contain private data and will be sent to the selected model. Actions may change the application. +                 Eviq will not move your pointer. Permission applies only to this process and chat.",
                identity.0.display()
            ))
            .title("Allow real desktop access?")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom("Allow this app".into(), "Cancel".into()))
            .parent(&window)
            .show(move |allowed| { let _ = send.send(allowed); });
        if !reply.await.unwrap_or(false) {
            return Err("Real desktop access was not granted.".into());
        }
        let mut slot = self.0.lock().await;
        if slot.is_some() || !visible(&window) || identify(pid)? != identity {
            return Err("The application, indicator window, or permission changed.".into());
        }
        window.set_always_on_top(true).map_err(|_| "Could not keep the real desktop indicator visible.")?;
        let label = format!("{} (PID {pid})", identity.0.display());
        let (revoked, mut stopped) = watch::channel(false);
        *slot = Some(Grant { root, session, pid, identity, revoked });
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = async { let _ = stopped.wait_for(|stopped| *stopped).await; } => break,
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {
                        if !visible(&window) {
                            app.state::<super::Desktop>().host.stop(&app, None).await;
                            break;
                        }
                    }
                }
            }
        });
        Ok(label)
    }

    pub(super) async fn stop(&self, app: &AppHandle, scope: Option<(&Path, &str)>) {
        let mut slot = self.0.lock().await;
        if slot.as_ref().is_some_and(|grant| scope.is_none_or(|(root, session)| grant.belongs_to(root, session))) {
            if let Some(grant) = slot.take() {
                grant.revoked.send_replace(true);
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_always_on_top(false);
            }
            let _ = app.emit("host-desktop-stopped", ());
        }
    }

    pub(super) async fn scoped_to(&self, root: &Path, session: &str) -> bool {
        self.0.lock().await.as_ref().is_some_and(|grant| grant.belongs_to(root, session))
    }

    pub(super) async fn agent(&self, app: &AppHandle, root: &Path, session: &str, input: &Value) -> Value {
        self.request(app, root, session, input).await.unwrap_or_else(|error| json!({"error":error}))
    }

    async fn request(&self, app: &AppHandle, root: &Path, session: &str, input: &Value) -> Result<Value, String> {
        let window = app.get_webview_window("main").ok_or("The real desktop indicator is unavailable.")?;
        if !visible(&window) {
            self.stop(app, Some((root, session))).await;
            return Err("Real desktop access ended because its indicator is not visible.".into());
        }
        let (mut revoked, pid, identity) = {
            let slot = self.0.lock().await;
            let grant = slot.as_ref().filter(|grant| grant.belongs_to(root, session)).ok_or("Real desktop access is off.")?;
            (grant.revoked.subscribe(), grant.pid, grant.identity.clone())
        };
        let request = agent_request(input, pid, &identity)?;
        let mut bytes = serde_json::to_vec(&request).map_err(|_| "Invalid real desktop request.")?;
        bytes.push(b'\n');
        tokio::select! {
            biased;
            _ = revoked.wait_for(|revoked| *revoked) => Err("Real desktop access was stopped.".into()),
            output = tokio::time::timeout(Duration::from_secs(5), async {
                let mut helper = Command::new("/usr/bin/python3");
                let parent = std::process::id();
                unsafe {
                    helper.pre_exec(move || {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        if libc::getppid() as u32 != parent {
                            return Err(std::io::Error::other("desktop already exited"));
                        }
                        Ok(())
                    });
                }
                let mut child = helper.args(["-I", "-u", "-c", include_str!("host_linux.py")])
                    .env_remove("NO_AT_BRIDGE")
                    .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
                    .kill_on_drop(true).spawn().map_err(|_| "Could not start the AT-SPI helper.")?;
                let mut stdin = child.stdin.take().ok_or("Missing AT-SPI helper input.")?;
                stdin.write_all(&bytes).await.map_err(|_| "Could not send the accessibility request.")?;
                drop(stdin);
                let output = child.wait_with_output().await.map_err(|_| "Could not read the accessibility reply.")?;
                serde_json::from_slice(&output.stdout).map_err(|_| "AT-SPI is unavailable on this desktop.")
            }) => output.map_err(|_| "The application did not answer its accessibility request in time.".to_string())?.map_err(str::to_owned),
        }
    }
}

fn agent_request(input: &Value, pid: u32, identity: &Identity) -> Result<Value, String> {
    let mut output = json!({"pid":pid,"identity":identity,"action":input["action"]});
    match input["action"].as_str() {
        Some("tree") => {}
        Some("invoke") => {
            for (key, max) in [("name", 160), ("role", 80), ("operation", 80)] {
                let value = input[key]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.chars().count() <= max)
                    .ok_or("Invoke requires a name, role, and listed accessibility operation.")?;
                output[key] = json!(value);
            }
        }
        _ => return Err("Only tree and invoke are allowed on the real desktop.".into()),
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_cannot_select_another_process_or_request_pointer_control() {
        let identity = Identity("/usr/bin/app".into(), "1".into(), 1000);
        let reply = agent_request(&json!({"action":"tree","pid":999}), 42, &identity).unwrap();
        assert_eq!(reply["pid"], 42);
        assert_eq!(reply["identity"], json!(identity));
        for action in ["open", "screenshot", "click", "key", "batch", "invoke"] {
            assert!(agent_request(&json!({"action": action}), 42, &identity).is_err());
        }
    }
}
