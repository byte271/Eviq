use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use super::{Ctx, Effect, Outcome, Tool, spec, str_arg};

const HELPER: &str = concat!(include_str!("atspi.py"), "\n", include_str!("computer_linux.py"));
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

/// Checks the element a model names, so the helper never sees a malformed selector.
pub(crate) fn selector(input: &Value, action: &str) -> Result<()> {
    let needs: &[&str] = match action {
        "invoke" => &["role", "operation"],
        "type" | "set" | "read" => &["role"],
        _ => return Ok(()),
    };
    ensure!(input["name"].is_string(), "{action} needs the element's name from the tree (it may be empty)");
    ensure!(needs.iter().all(|key| !str_arg(input, key).is_empty()), "{action} needs name, {}", needs.join(" and "));
    ensure!(input["nth"].is_null() || input["nth"].as_u64().is_some(), "nth must be a whole number from the tree");
    match action {
        "type" => ensure!(input["text"].as_str().is_some_and(|text| text.len() <= 8192), "type needs text of at most 8192 bytes"),
        "set" => ensure!(input["value"].is_number(), "set needs a numeric value"),
        _ => {}
    }
    Ok(())
}

fn request(mut input: Value, apps: &std::collections::BTreeMap<String, std::path::PathBuf>) -> Result<Value> {
    let action = str_arg(&input, "action");
    ensure!(
        matches!(action, "open" | "tree" | "invoke" | "type" | "set" | "read" | "batch" | "marks" | "screenshot" | "click" | "key"),
        "unknown computer action"
    );
    selector(&input, action)?;
    if action == "click" {
        let inside = |key: &str, limit: i64| input[key].as_i64().is_some_and(|at| (0..limit).contains(&at));
        ensure!(inside("x", 1280) && inside("y", 800), "click needs x and y inside the 1280×800 desktop");
        return Ok(json!({"action":"live_click", "x":input["x"], "y":input["y"]}));
    }
    if action == "key" {
        let key = str_arg(&input, "key");
        ensure!(!key.is_empty() && key.chars().count() <= 16, "key needs one character or a key name such as Enter");
        return Ok(json!({"action":"live_key", "key":key}));
    }
    if action == "batch" {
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
            "Control an isolated Linux desktop with no network or workspace access. Open a configured app by alias, then work through its accessibility tree: tree lists controls with their states, text and values (filter with query, page with offset); invoke runs a listed operation; type replaces the text of an editable field (append=true adds to it); set changes a slider or spin value; read returns an element's full text. Elements are named by exact name and role, plus nth when the tree shows one. Use batch for up to 8 invoke steps, each with a tree postcondition; the first failure stops it. Only when a control is missing from the tree, use marks or screenshot to see the screen, then click x,y and key (one character or Enter, Tab, Escape, Backspace, arrows). After marks, later calls attach only the changed rectangle unless full=true.",
            json!({"type":"object","properties":{
                "action":{"enum":["open","tree","invoke","type","set","read","batch","marks","screenshot","click","key"]},
                "app":{"type":"string"},"name":{"type":"string"},"role":{"type":"string"},
                "nth":{"type":"integer","minimum":0},"query":{"type":"string"},"offset":{"type":"integer","minimum":0},
                "text":{"type":"string"},"append":{"type":"boolean"},"value":{"type":"number"},
                "x":{"type":"integer"},"y":{"type":"integer"},"key":{"type":"string"},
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
            "type" | "set" | "read" => format!(": {} {:?}", str_arg(input, "role"), str_arg(input, "name")),
            "click" | "live_click" => format!(": {},{}", input["x"], input["y"]),
            "key" | "live_key" => format!(": {}", str_arg(input, "key")),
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
            "Work in the one real desktop application the user granted for this chat, in the background, without moving their pointer, typing on their keyboard or taking screenshots. tree lists controls with states, text and values (filter with query, page with offset); invoke runs a listed operation; type replaces an editable field's text (append=true adds to it); set changes a slider or spin value; read returns an element's full text. Name elements by exact name and role, plus nth when the tree shows one. Every call asks the user first.",
            json!({"type":"object","properties":{
                "action":{"enum":["tree","invoke","type","set","read"]},"name":{"type":"string"},
                "role":{"type":"string"},"operation":{"type":"string"},
                "nth":{"type":"integer","minimum":0},"query":{"type":"string"},"offset":{"type":"integer","minimum":0},
                "text":{"type":"string"},"append":{"type":"boolean"},"value":{"type":"number"}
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
            let action = str_arg(&input, "action").to_owned();
            ensure!(matches!(action.as_str(), "tree" | "invoke" | "type" | "set" | "read"), "unknown host_computer action");
            selector(&input, &action)?;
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
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
entry = Gtk.Entry()
entry.get_accessible().set_name("Note")
scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 10, 1)
scale.get_accessible().set_name("Level")
for child in (button, entry, scale):
    box.add(child)
window.add(box)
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
            let reply = session.request(&json!({"action":"tree","app":"fixture","query":"note"})).await.unwrap();
            assert!(reply["text"].as_str().is_some_and(|text| text.contains("editable") && !text.contains("push button")), "{reply}");
            let field = json!({"app":"fixture","name":"Note","role":"text"});
            let mut typed = field.clone();
            typed["action"] = json!("type");
            typed["text"] = json!("hello from Eviq");
            let reply = session.request(&typed).await.unwrap();
            assert_eq!(reply["text"], "Text entered.", "{reply}");
            let mut read = field.clone();
            read["action"] = json!("read");
            assert_eq!(session.request(&read).await.unwrap()["text"], "hello from Eviq");
            let level = json!({"action":"set","app":"fixture","name":"Level","role":"slider","value":7});
            let reply = session.request(&level).await.unwrap();
            assert!(reply["text"].as_str().is_some_and(|text| text.contains('7')), "{reply}");
            let reply = session.request(&json!({"action":"set","app":"fixture","name":"Level","role":"slider","value":70})).await.unwrap();
            assert!(reply["error"].as_str().is_some_and(|error| error.contains("between")), "{reply}");
            let reply = session.request(&json!({"action":"read","app":"fixture","name":"Missing","role":"text"})).await.unwrap();
            assert!(reply["error"].as_str().is_some_and(|error| error.contains("found 0")), "{reply}");
            let response = session.request(&json!({"action":"screenshot"})).await.unwrap();
            assert!(response["png"].as_str().is_some_and(|image| image.starts_with("iVBOR")), "{response}");
            let initial = session.request(&json!({"action":"live_frame"})).await.unwrap();
            assert!(initial["png"].as_str().is_some_and(|image| image.starts_with("iVBOR")), "{initial}");
            let reply = session.request(&json!({"action":"live_click","x":120,"y":62})).await.unwrap();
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
