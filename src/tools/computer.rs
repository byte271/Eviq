//! `computer`: see and drive the desktop: screenshots, mouse and keyboard. Off unless the config
//! sets `computer = true`; every action is an approval-gated effect and none of it runs inside the
//! shell sandbox, because it acts on the user's real screen.
//!
//! Backends shell out to standard tools: X11 uses `xdotool` plus ImageMagick `import` or `scrot`;
//! macOS uses `screencapture`, `sips`, `osascript`, and `cliclick` for the mouse.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;

use super::{Ctx, Effect, Outcome, Tool, args, spec, str_arg};
use crate::message::ToolSpec;

/// Screenshots are scaled so the long side is at most this many pixels; the model works in
/// screenshot coordinates and Eviq maps them back to the screen.
const LONG_SIDE: u32 = 1280;

pub struct Computer {
    /// Screen units per screenshot pixel, from the last screenshot.
    scale: Mutex<f64>,
}

impl Computer {
    pub fn new() -> Self {
        Self { scale: Mutex::new(1.0) }
    }
}

#[derive(Deserialize)]
struct Act {
    action: String,
    x: Option<f64>,
    y: Option<f64>,
    to_x: Option<f64>,
    to_y: Option<f64>,
    text: Option<String>,
    keys: Option<String>,
    button: Option<String>,
    #[serde(default)]
    double: bool,
    direction: Option<String>,
    amount: Option<u32>,
}

impl Tool for Computer {
    fn spec(&self) -> ToolSpec {
        spec(
            "computer",
            "See and control the user's desktop. `screenshot` returns the screen as an image. `click` \
             (x, y, button left|right|middle, double), `move` (x, y), `drag` (x, y, to_x, to_y), `type` (text), \
             `key` (keys like \"ctrl+s\", \"Return\", \"cmd+space\") and `scroll` (x, y, direction up|down|left|right, \
             amount) act, then return a fresh screenshot. Coordinates are pixels in the latest screenshot. Prefer \
             files, the shell and `fetch` when they can do the job; use this for apps that only have a GUI.",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["screenshot", "click", "move", "drag", "type", "key", "scroll"]},
                    "x": {"type": "number"}, "y": {"type": "number"},
                    "to_x": {"type": "number"}, "to_y": {"type": "number"},
                    "text": {"type": "string"},
                    "keys": {"type": "string"},
                    "button": {"type": "string", "enum": ["left", "right", "middle"]},
                    "double": {"type": "boolean"},
                    "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                    "amount": {"type": "integer", "description": "Scroll steps, default 3"}
                },
                "required": ["action"]
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, input: &Value) -> String {
        let a = str_arg(input, "action");
        let at = match (input.get("x").and_then(Value::as_f64), input.get("y").and_then(Value::as_f64)) {
            (Some(x), Some(y)) => format!(" {x:.0},{y:.0}"),
            _ => String::new(),
        };
        let what = match a {
            "type" => format!(" {:?}", crate::tools::clip(str_arg(input, "text"), 60)),
            "key" => format!(" {}", str_arg(input, "keys")),
            _ => String::new(),
        };
        format!("computer {a}{at}{what}")
    }

    fn run<'a>(&'a self, input: Value, _: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let act: Act = args(input)?;
            let os = Os::detect()?;
            if act.action != "screenshot" {
                let scale = *self.scale.lock().unwrap();
                os.act(&act, scale).await?;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            let (png, w, h, scale) = os.screenshot().await?;
            *self.scale.lock().unwrap() = scale;
            let data = base64::engine::general_purpose::STANDARD.encode(png);
            let done = if act.action == "screenshot" { "Screenshot".to_string() } else { format!("Did {}; screenshot", act.action) };
            Ok(Outcome {
                image: Some(("image/png".into(), data)),
                ..Outcome::ok(format!("{done} attached ({w}x{h} pixels; use these coordinates)."), format!("{done} {w}x{h}"))
            })
        })
    }
}

/// One line saying whether this machine can be controlled, and what to install if not.
pub fn readiness() -> String {
    let has = |p: &str| crate::doctor::on_path(p);
    match Os::detect() {
        Err(e) => format!("{e}."),
        Ok(Os::X11) => {
            let mut missing = Vec::new();
            if !has("xdotool") {
                missing.push("xdotool");
            }
            if !has("import") && !has("scrot") {
                missing.push("imagemagick (or scrot)");
            }
            if missing.is_empty() { "Ready on X11.".into() } else { format!("Install {} first.", missing.join(" and ")) }
        }
        Ok(Os::Mac) => {
            if has("cliclick") {
                "Ready on macOS; allow your terminal under Privacy & Security → Accessibility and Screen Recording.".into()
            } else {
                "Mouse control needs `brew install cliclick`; allow your terminal under Privacy & Security → Accessibility.".into()
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Os {
    X11,
    Mac,
}

impl Os {
    fn detect() -> Result<Self> {
        if cfg!(target_os = "macos") {
            return Ok(Os::Mac);
        }
        if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return Ok(Os::X11);
        }
        bail!("computer use supports X11 and macOS; this session has neither (Wayland and Windows are not supported yet)")
    }

    /// PNG bytes, their size, and screen units per pixel.
    async fn screenshot(self) -> Result<(Vec<u8>, u32, u32, f64)> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("screen.png");
        let path = file.to_str().context("temporary path is not UTF-8")?;
        let screen = match self {
            Os::X11 => {
                let geo = run("xdotool", &["getdisplaygeometry"]).await?;
                let mut it = geo.split_whitespace().filter_map(|n| n.parse::<f64>().ok());
                let (w, h) = (it.next().context("screen size")?, it.next().context("screen size")?);
                let fit = format!("{LONG_SIDE}x{LONG_SIDE}>");
                if run("import", &["-window", "root", "-resize", &fit, path]).await.is_err() {
                    run("scrot", &["-o", path]).await.map_err(|_| anyhow!("install ImageMagick (`import`) or `scrot` for screenshots"))?;
                }
                (w, h)
            }
            Os::Mac => {
                run("screencapture", &["-x", "-t", "png", path]).await?;
                run("sips", &["-Z", &LONG_SIDE.to_string(), path]).await?;
                let b = run("osascript", &["-e", "tell application \"Finder\" to get bounds of window of desktop"]).await?;
                let n: Vec<f64> = b.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                (*n.get(2).context("screen size")?, *n.get(3).context("screen size")?)
            }
        };
        let png = std::fs::read(&file)?;
        let (w, h) = png_size(&png).context("the screenshot is not a PNG")?;
        let scale = (screen.0 / f64::from(w.max(1))).max(screen.1 / f64::from(h.max(1)));
        Ok((png, w, h, scale))
    }

    async fn act(self, a: &Act, scale: f64) -> Result<()> {
        let at = |x: Option<f64>, y: Option<f64>| -> Result<(String, String)> {
            let (x, y) = (x.context("needs x")?, y.context("needs y")?);
            Ok(((x * scale).round().to_string(), (y * scale).round().to_string()))
        };
        let button = match a.button.as_deref().unwrap_or("left") {
            "left" => 1,
            "middle" => 2,
            "right" => 3,
            b => bail!("unknown button `{b}`"),
        };
        match (self, a.action.as_str()) {
            (Os::X11, "click") => {
                let (x, y) = at(a.x, a.y)?;
                let b = button.to_string();
                let mut v = vec!["mousemove", "--sync", &x, &y, "click"];
                if a.double {
                    v.extend(["--repeat", "2"]);
                }
                v.push(&b);
                run("xdotool", &v).await?;
            }
            (Os::X11, "move") => {
                let (x, y) = at(a.x, a.y)?;
                run("xdotool", &["mousemove", "--sync", &x, &y]).await?;
            }
            (Os::X11, "drag") => {
                let ((x, y), (tx, ty)) = (at(a.x, a.y)?, at(a.to_x, a.to_y)?);
                run("xdotool", &["mousemove", "--sync", &x, &y, "mousedown", "1", "mousemove", "--sync", &tx, &ty, "mouseup", "1"]).await?;
            }
            (Os::X11, "type") => {
                run("xdotool", &["type", "--delay", "12", "--", a.text.as_deref().context("needs text")?]).await?;
            }
            (Os::X11, "key") => {
                let keys = a.keys.as_deref().context("needs keys")?;
                let mut v = vec!["key", "--"];
                v.extend(keys.split_whitespace());
                run("xdotool", &v).await?;
            }
            (Os::X11, "scroll") => {
                let (x, y) = at(a.x, a.y)?;
                let b = match a.direction.as_deref().unwrap_or("down") {
                    "up" => "4",
                    "down" => "5",
                    "left" => "6",
                    "right" => "7",
                    d => bail!("unknown direction `{d}`"),
                };
                let n = a.amount.unwrap_or(3).clamp(1, 50).to_string();
                run("xdotool", &["mousemove", "--sync", &x, &y, "click", "--repeat", &n, b]).await?;
            }
            (Os::Mac, "type") => {
                let text = a.text.as_deref().context("needs text")?;
                let script = format!("tell application \"System Events\" to keystroke {}", applescript_string(text));
                run("osascript", &["-e", &script]).await?;
            }
            (Os::Mac, "key") => run("osascript", &["-e", &mac_key(a.keys.as_deref().context("needs keys")?)?]).await.map(drop)?,
            (Os::Mac, "click" | "move" | "drag" | "scroll") => {
                let (x, y) = at(a.x, a.y)?;
                let p = format!("{x},{y}");
                let cmd = match (a.action.as_str(), button, a.double) {
                    ("move", ..) => vec![format!("m:{p}")],
                    ("drag", ..) => {
                        let (tx, ty) = at(a.to_x, a.to_y)?;
                        vec![format!("dd:{p}"), format!("du:{tx},{ty}")]
                    }
                    ("scroll", ..) => bail!("scrolling on macOS is not supported yet; use `key` with Page_Down or arrow keys"),
                    (_, 3, _) => vec![format!("rc:{p}")],
                    (_, _, true) => vec![format!("dc:{p}")],
                    _ => vec![format!("c:{p}")],
                };
                let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
                run("cliclick", &refs).await.map_err(|e| anyhow!("{e:#}; mouse control on macOS needs `brew install cliclick`"))?;
            }
            (_, other) => bail!("unknown action `{other}`"),
        }
        Ok(())
    }
}

async fn run(program: &str, argv: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(argv)
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("`{program}` is not installed or cannot run"))?;
    if !out.status.success() {
        bail!("`{program}` failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let n = |i: usize| u32::from_be_bytes(png[i..i + 4].try_into().unwrap());
    Some((n(16), n(20)))
}

fn applescript_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `cmd+shift+4` → `keystroke "4" using {command down, shift down}`; named keys use key codes.
fn mac_key(keys: &str) -> Result<String> {
    let mut parts: Vec<&str> = keys.split('+').map(str::trim).collect();
    let key = parts.pop().filter(|k| !k.is_empty()).context("needs a key")?;
    let mods: Vec<&str> = parts
        .iter()
        .map(|m| match m.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "meta" => Ok("command down"),
            "ctrl" | "control" => Ok("control down"),
            "alt" | "option" => Ok("option down"),
            "shift" => Ok("shift down"),
            other => Err(anyhow!("unknown modifier `{other}`")),
        })
        .collect::<Result<_>>()?;
    let code = match key.to_ascii_lowercase().as_str() {
        "return" | "enter" => Some(36),
        "tab" => Some(48),
        "space" => Some(49),
        "backspace" | "delete" => Some(51),
        "escape" | "esc" => Some(53),
        "left" => Some(123),
        "right" => Some(124),
        "down" => Some(125),
        "up" => Some(126),
        "page_up" | "pageup" => Some(116),
        "page_down" | "pagedown" => Some(121),
        _ => None,
    };
    let press = match code {
        Some(c) => format!("key code {c}"),
        None if key.chars().count() == 1 => format!("keystroke {}", applescript_string(key)),
        None => bail!("unknown key `{key}`"),
    };
    let using = if mods.is_empty() { String::new() } else { format!(" using {{{}}}", mods.join(", ")) };
    Ok(format!("tell application \"System Events\" to {press}{using}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_keys_and_png_size() {
        assert_eq!(mac_key("cmd+s").unwrap(), "tell application \"System Events\" to keystroke \"s\" using {command down}");
        assert_eq!(mac_key("Return").unwrap(), "tell application \"System Events\" to key code 36");
        assert!(mac_key("hyper+x").is_err() && mac_key("F99").is_err());
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1280u32.to_be_bytes());
        png.extend(800u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((1280, 800)));
        assert_eq!(applescript_string("say \"hi\""), "\"say \\\"hi\\\"\"");
    }
}
