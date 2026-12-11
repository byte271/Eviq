use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use super::{Ctx, Effect, Outcome, Tool, spec, str_arg};

const HELPER: &str = include_str!("computer_linux.py");
const PROGRAMS: &[&str] = &["/usr/bin/bwrap", "/usr/bin/dbus-run-session", "/usr/bin/xvfb-run", "/usr/bin/Xvfb", "/usr/bin/python3"];

pub fn readiness() -> String {
    match PROGRAMS.iter().find(|path| !std::path::Path::new(path).is_file()) {
        Some(path) => format!("Missing {path}; isolated desktop is disabled."),
        None => "Ready to try the isolated Xvfb desktop (requires Linux namespaces and Python GI/AT-SPI).".into(),
    }
}

struct Session {
    _process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Session {
    fn start() -> Result<Self> {
        Self::start_with(HELPER)
    }

    fn start_with(helper: &str) -> Result<Self> {
        let mut cmd = Command::new(PROGRAMS[0]);
        cmd.env_clear().args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--dir",
            "/run",
            "--ro-bind-try",
            "/etc/alternatives",
            "/etc/alternatives",
            "--ro-bind",
            "/etc/passwd",
            "/etc/passwd",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "GTK_MODULES",
            "gail:atk-bridge",
            "--setenv",
            "NO_AT_BRIDGE",
            "0",
            "--",
            "/usr/bin/dbus-run-session",
            "--",
            "/usr/bin/xvfb-run",
            "-a",
            "-s",
            "-screen 0 1280x800x24 -nolisten tcp",
            "/usr/bin/python3",
            "-I",
            "-u",
            "-c",
            helper,
        ]);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting the isolated desktop; install bubblewrap, Xvfb, xauth and Python GI/AT-SPI")?;
        let input = child.stdin.take().context("missing desktop request pipe")?;
        let output = BufReader::new(child.stdout.take().context("missing desktop response pipe")?);
        Ok(Self { _process: child, input, output })
    }

    async fn request(&mut self, value: &Value) -> Result<Value> {
        let mut request = serde_json::to_vec(value)?;
        ensure!(request.len() <= 16_384, "computer request exceeds 16 KiB");
        request.push(b'\n');
        self.input.write_all(&request).await?;
        let mut output = (&mut self.output).take(8 * 1024 * 1024);
        loop {
            let mut line = String::new();
            ensure!(output.read_line(&mut line).await? != 0, "isolated desktop exited or exceeded its response limit");
            ensure!(line.ends_with('\n'), "incomplete or oversized desktop response");
            if let Some(reply) = line.strip_prefix("EVIQ ") {
                return Ok(serde_json::from_str(reply)?);
            }
        }
    }
}

pub struct Computer {
    session: Mutex<Option<(String, Session)>>,
    live: bool,
}

impl Computer {
    pub fn new() -> Self {
        Self { session: Mutex::new(None), live: false }
    }

    pub fn live() -> Self {
        Self { live: true, ..Self::new() }
    }
}

pub(crate) async fn serve_live() -> Result<()> {
    let cfg = crate::config::Config::load()?;
    let mut session = Session::start()?;
    loop {
        let Ok(frame) = tokio::task::spawn_blocking(|| crate::desktop::read_frame(32_768)).await? else { return Ok(()) };
        let input = match frame["kind"].as_str() {
            Some("agent") => request(frame["input"].clone(), &cfg.computer_apps).map(|mut input| {
                input["picture"] = json!(cfg.computer_picture == Some(true));
                input
            }),
            Some("frame") => Ok(json!({"action":"live_frame"})),
            Some("click") => Ok(json!({"action":"live_click", "x":frame["x"], "y":frame["y"]})),
            Some("key") => Ok(json!({"action":"live_key", "key":frame["key"]})),
            _ => Err(anyhow::anyhow!("unknown live desktop request")),
        };
        let response = match input {
            Ok(input) => {
                tokio::time::timeout(Duration::from_secs(15), session.request(&input)).await.context("live desktop timed out")??
            }
            Err(error) => json!({"error": error.to_string()}),
        };
        crate::desktop::emit(&response);
    }
}

fn request(mut input: Value, apps: &std::collections::BTreeMap<String, std::path::PathBuf>) -> Result<Value> {
    let action = str_arg(&input, "action");
    ensure!(matches!(action, "open" | "tree" | "invoke" | "batch" | "marks" | "screenshot"), "unknown computer action");
    if action == "invoke" {
        ensure!(["name", "role", "operation"].iter().all(|key| !str_arg(&input, key).is_empty()), "invoke needs name, role and operation");
    } else if action == "batch" {
        let steps = input["steps"].as_array().filter(|steps| (1..=8).contains(&steps.len())).context("batch needs 1–8 steps")?;
        for step in steps {
            ensure!(
                ["name", "role", "operation"].iter().all(|key| !str_arg(step, key).is_empty()),
                "each step needs name, role and operation"
            );
            let expected = &step["expect"];
            ensure!(
                ["name", "role"].iter().all(|key| !str_arg(expected, key).is_empty()) && expected["present"].is_boolean(),
                "each step needs expect.name, expect.role and expect.present"
            );
        }
    }
    if action != "screenshot" {
        let app = str_arg(&input, "app");
        let path = apps.get(app).context("app is not permitted; add it to the user config's [computer_apps]")?;
        if action == "open" {
            let path = path.canonicalize().context("resolving the configured application")?;
            ensure!(path.starts_with("/usr") && path.is_file(), "application must be an installed executable under /usr");
            input["executable"] = json!(path);
        }
    }
    Ok(input)
}

impl Tool for Computer {
    fn spec(&self) -> crate::message::ToolSpec {
        spec(
            "computer",
            "Control an isolated Linux desktop with no network or workspace access. Open a configured app by alias, inspect its AT-SPI tree, or invoke a unique element by exact name and role without moving the pointer. Use marks for a screenshot with numbered controls: subsequent calls attach only the changed pixel rectangle [left, top, right, bottom] unless full=true. Use screenshot for an unmarked full frame. Use batch for up to 8 actions in one app; each needs a tree postcondition and the first failure stops the batch.",
            json!({"type":"object","properties":{
                "action":{"enum":["open","tree","invoke","batch","marks","screenshot"]},
                "app":{"type":"string"},"name":{"type":"string"},"role":{"type":"string"},
                "full":{"type":"boolean","description":"Send a full marked frame instead of only the changed region"},
                "operation":{"type":"string","description":"Exact accessibility action listed in the tree"},
                "steps":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","properties":{
                    "name":{"type":"string"},"role":{"type":"string"},"operation":{"type":"string"},
                    "expect":{"type":"object","properties":{"name":{"type":"string"},"role":{"type":"string"},"present":{"type":"boolean"}},
                    "required":["name","role","present"]}
                },"required":["name","role","operation","expect"]}}
            },"required":["action"]}),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        let action = str_arg(input, "action");
        let app = str_arg(input, "app");
        let detail = match action {
            "invoke" => format!(": {} {} {:?}", str_arg(input, "operation"), str_arg(input, "role"), str_arg(input, "name")),
            "batch" => format!(": {}", input["steps"]),
            _ => String::new(),
        };
        format!("isolated computer {action} {app}{detail}")
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let cfg = crate::config::Config::load()?;
            let mut input = request(input, &cfg.computer_apps)?;
            input["picture"] = json!(cfg.computer_picture == Some(true));
            let response = if self.live {
                let _transaction = self.session.lock().await;
                let request = json!({"type":"computer_live_request", "input":input});
                tokio::task::spawn_blocking(move || {
                    crate::desktop::emit(&request);
                    crate::desktop::read_frame(8 * 1024 * 1024)
                })
                .await??
            } else {
                let mut slot = self.session.lock().await;
                let mut session = match slot.take() {
                    Some((id, session)) if id == cx.session_id => session,
                    _ => Session::start()?,
                };
                let response = tokio::select! {
                    biased;
                    _ = cx.cancel.fired() => anyhow::bail!("computer session stopped"),
                    result = tokio::time::timeout(Duration::from_secs(15), session.request(&input)) => result.context("isolated desktop timed out")??,
                };
                *slot = Some((cx.session_id.clone(), session));
                response
            };
            let mut result = match response["error"].as_str() {
                Some(error) => Outcome::fail(crate::redact::redact(error)),
                None => Outcome::ok(crate::redact::redact(response["text"].as_str().unwrap_or_default()), self.title(&input)),
            };
            result.image = response["png"].as_str().map(|png| ("image/png".into(), png.into()));
            result.pictures = response["pictures"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            Ok(result)
        })
    }
}

#[derive(Default)]
pub struct HostComputer(Mutex<()>);

impl Tool for HostComputer {
    fn spec(&self) -> crate::message::ToolSpec {
        spec(
            "host_computer",
            "Inspect (tree) or invoke an exact name, role, and listed accessibility operation in the one user-selected real desktop application. Both actions require approval. Never moves the host pointer or captures screenshots.",
            json!({"type":"object","properties":{
                "action":{"enum":["tree","invoke"]},"name":{"type":"string"},
                "role":{"type":"string"},"operation":{"type":"string"}
            },"required":["action"]}),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        format!("real desktop accessibility {}", str_arg(input, "action"))
    }

    fn run<'a>(&'a self, input: Value, _: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let _guard = self.0.lock().await;
            let title = self.title(&input);
            let response = tokio::task::spawn_blocking(move || {
                crate::desktop::emit(&json!({"type":"computer_host_request","input":input}));
                crate::desktop::read_frame(128 * 1024)
            })
            .await??;
            Ok(match response["error"].as_str() {
                Some(error) => Outcome::fail(crate::redact::redact(error)),
                None => Outcome::ok(crate::redact::redact(str_arg(&response, "text")), title),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_cannot_select_an_unpermitted_app_or_request_host_control() {
        for call in [
            json!({"action":"open","app":"unlisted","executable":"/usr/bin/bash"}),
            json!({"action":"tree","app":"unlisted"}),
            json!({"action":"real"}),
            json!({"action":"live_click","x":0,"y":0}),
            json!({"action":"live_key","key":"Tab"}),
            json!({"action":"invoke","app":"unlisted"}),
        ] {
            assert!(request(call, &Default::default()).is_err());
        }
    }

    #[tokio::test]
    #[ignore = "requires bubblewrap, Xvfb, dbus and PyGObject with GTK 3 and AT-SPI"]
    async fn private_display_and_atspi_are_available() {
        let helper = format!(
            "{}\n{HELPER}",
            r#"
from pathlib import Path
import os
assert not Path("/home").exists()
assert not Path("/run/user").exists()
assert not Path("/sys").exists()
Path("/tmp/fixture").write_text('''#!/usr/bin/python3
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk
window = Gtk.Window(title="Isolated fixture")
window.move(50, 50)
window.set_default_size(180, 60)
button = Gtk.Button(label="Before")
button.connect("clicked", lambda control: control.set_label("After" if control.get_label() == "Before" else "Before"))
window.add(button)
window.show_all()
Gtk.main()
''')
os.chmod("/tmp/fixture", 0o700)
"#
        );
        tokio::time::timeout(Duration::from_secs(15), async {
            let mut session = Session::start_with(&helper).unwrap();
            let open = session.request(&json!({"action":"open","app":"fixture","executable":"/tmp/fixture"})).await.unwrap();
            assert!(open.get("error").is_none(), "{open}");
            let tree = json!({"action":"tree","app":"fixture"});
            loop {
                let reply = session.request(&tree).await.unwrap();
                if reply["text"].as_str().is_some_and(|text| text.contains("Before")) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let marks = json!({"action":"marks","app":"fixture"});
            let frame = session.request(&marks).await.unwrap();
            let details: Value =
                serde_json::from_str(frame["text"].as_str().unwrap_or_default()).unwrap_or_else(|error| panic!("{error}: {frame}"));
            assert_eq!(details["changed_region"], json!([0, 0, 1280, 800]));
            assert_eq!(details["marks"][0]["name"], "Before");
            let unchanged = session.request(&marks).await.unwrap();
            assert!(unchanged.get("png").is_none(), "unchanged pixels should not be sent");
            let click = json!({"action":"invoke","app":"fixture","name":"Before","role":"push button","operation":"click"});
            let reply = session.request(&click).await.unwrap();
            assert!(reply.get("error").is_none(), "{reply}");
            tokio::time::sleep(Duration::from_millis(150)).await;
            let changed = session.request(&marks).await.unwrap();
            let details: Value =
                serde_json::from_str(changed["text"].as_str().unwrap_or_default()).unwrap_or_else(|error| panic!("{error}: {changed}"));
            assert_eq!(details["marks"][0]["name"], "After");
            assert!(details["changed_region"].is_array() && details["changed_region"] != json!([0, 0, 1280, 800]), "{details}");
            assert!(changed["png"].is_string());
            let batch = json!({"action":"batch","app":"fixture","picture":true,"steps":[
                {"name":"After","role":"push button","operation":"click","expect":{"name":"Before","role":"push button","present":true}},
                {"name":"Before","role":"push button","operation":"click","expect":{"name":"Before","role":"push button","present":true}},
                {"name":"After","role":"push button","operation":"click","expect":{"name":"Before","role":"push button","present":true}}
            ]});
            let reply = session.request(&batch).await.unwrap();
            assert!(reply["error"].as_str().is_some_and(|error| error.contains("Step 2 (1 verified)")), "{reply}");
            assert_eq!(reply["pictures"].as_array().unwrap().len(), 1);
            assert!(reply["pictures"][0].as_str().unwrap().starts_with("iVBOR"));
            let reply = session.request(&tree).await.unwrap();
            assert!(reply["text"].as_str().is_some_and(|text| text.contains("After")), "{reply}");
            let response = session.request(&json!({"action":"screenshot"})).await.unwrap();
            assert!(response["png"].as_str().is_some_and(|image| image.starts_with("iVBOR")), "{response}");
            let initial = session.request(&json!({"action":"live_frame"})).await.unwrap();
            assert!(initial["png"].as_str().is_some_and(|image| image.starts_with("iVBOR")), "{initial}");
            let reply = session.request(&json!({"action":"live_click","x":120,"y":75})).await.unwrap();
            assert!(reply.get("error").is_none(), "{reply}");
            let reply = session.request(&json!({"action":"live_key","key":"F"})).await.unwrap();
            assert!(reply.get("error").is_none(), "{reply}");
            tokio::time::sleep(Duration::from_millis(150)).await;
            let reply = session.request(&tree).await.unwrap();
            assert!(reply["text"].as_str().is_some_and(|text| text.contains("Before")), "{reply}");
            let changed = session.request(&json!({"action":"live_frame"})).await.unwrap();
            assert_ne!(initial["png"], changed["png"]);
        })
        .await
        .unwrap();
    }
}
