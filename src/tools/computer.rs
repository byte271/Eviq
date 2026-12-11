//! `computer`: see and drive the desktop: screenshots, mouse and keyboard. Off unless the config
//! sets `computer = true`; every action is an approval-gated effect and none of it runs inside the
//! shell sandbox, because it acts on the user's real screen.
//!
//! Backends shell out to standard tools: X11 uses `xdotool` plus ImageMagick `import` or `scrot`;
//! Wayland uses `grim`, `ydotool` (with `ydotoold` running) for the mouse and `wtype` for keys;
//! macOS uses `screencapture`, `sips`, `osascript`, and `cliclick` for the mouse.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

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
    target: Option<String>,
    seconds: Option<f64>,
}

impl Tool for Computer {
    fn spec(&self) -> ToolSpec {
        spec(
            "computer",
            "See and control the user's desktop. `screenshot` returns the screen as an image. `click` \
             (x, y, button left|right|middle, double), `move` (x, y), `drag` (x, y, to_x, to_y), `type` (text), \
             `key` (keys like \"ctrl+s\", \"Return\", \"cmd+space\"), `scroll` (x, y, direction up|down|left|right, \
             amount), `open` (target: an app name, file or URL) and `wait` (seconds) act, then return a fresh \
             screenshot. `zoom` (x, y, to_x, to_y) returns that region at full resolution, to read small text. \
             Coordinates are pixels in the latest full screenshot. Prefer files, the shell, `fetch` and `browser` \
             when they can do the job; use this for apps that only have a GUI.",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["screenshot", "click", "move", "drag", "type", "key", "scroll", "zoom", "open", "wait"]},
                    "x": {"type": "number"}, "y": {"type": "number"},
                    "to_x": {"type": "number"}, "to_y": {"type": "number"},
                    "text": {"type": "string"},
                    "keys": {"type": "string"},
                    "button": {"type": "string", "enum": ["left", "right", "middle"]},
                    "double": {"type": "boolean"},
                    "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                    "amount": {"type": "integer", "description": "Scroll steps, default 3"},
                    "target": {"type": "string", "description": "With open: an app name, a file path or a URL"},
                    "seconds": {"type": "number", "description": "With wait: how long, at most 10"}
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
            "open" => format!(" {}", str_arg(input, "target")),
            _ => String::new(),
        };
        format!("computer {a}{at}{what}")
    }

    fn run<'a>(&'a self, input: Value, _: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let act: Act = args(input)?;
            let os = Os::detect()?;
            let scale = *self.scale.lock().unwrap();
            if act.action == "zoom" {
                let (png, w, h) = os.zoom(&act, scale).await?;
                let data = base64::engine::general_purpose::STANDARD.encode(png);
                return Ok(Outcome {
                    image: Some(("image/png".into(), data)),
                    ..Outcome::ok(
                        format!(
                            "Zoomed region attached ({w}x{h}). Its pixels are not screen coordinates; click using the full screenshot."
                        ),
                        format!("Zoomed {w}x{h}"),
                    )
                });
            }
            match act.action.as_str() {
                "screenshot" => {}
                "wait" => tokio::time::sleep(Duration::from_secs_f64(act.seconds.unwrap_or(1.0).clamp(0.1, 10.0))).await,
                "open" => {
                    os.open(act.target.as_deref().context("needs target")?).await?;
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                }
                _ => {
                    os.act(&act, scale).await?;
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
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

/// The command that installs `packages` with this machine's package manager.
fn install_command(packages: &[&str]) -> String {
    let has = |p: &str| crate::doctor::on_path(p);
    let list = packages.join(" ");
    let (cmd, fix): (&str, fn(&str) -> String) = if has("brew") {
        ("brew install", str::to_string)
    } else if has("apt-get") {
        ("sudo apt install", str::to_string)
    } else if has("dnf") {
        ("sudo dnf install", |l: &str| l.replace("imagemagick", "ImageMagick"))
    } else if has("pacman") {
        ("sudo pacman -S", str::to_string)
    } else if has("zypper") {
        ("sudo zypper install", |l: &str| l.replace("imagemagick", "ImageMagick"))
    } else if has("apk") {
        ("sudo apk add", str::to_string)
    } else {
        return format!("Install {list} with your package manager.");
    };
    format!("Install with: {cmd} {}", fix(&list))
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
                missing.push("imagemagick");
            }
            if missing.is_empty() { "Ready on X11.".into() } else { install_command(&missing) }
        }
        Ok(Os::Wayland) => {
            let missing: Vec<&str> = ["grim", "ydotool", "wtype"].into_iter().filter(|t| !has(t)).collect();
            if missing.is_empty() {
                "Ready on Wayland (ydotoold must be running).".into()
            } else {
                format!("{} Then start ydotoold.", install_command(&missing))
            }
        }
        Ok(Os::Mac) => {
            if has("cliclick") {
                "Ready on macOS; allow your terminal under Privacy & Security → Accessibility and Screen Recording.".into()
            } else {
                format!("{}, then allow your terminal under Privacy & Security → Accessibility.", install_command(&["cliclick"]))
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Os {
    X11,
    Wayland,
    Mac,
}

impl Os {
    fn detect() -> Result<Self> {
        if cfg!(target_os = "macos") {
            return Ok(Os::Mac);
        }
        if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Ok(Os::Wayland);
        }
        if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some() {
            return Ok(Os::X11);
        }
        bail!("no desktop session here: desktop control needs X11, Wayland or macOS (Windows is not supported yet)")
    }

    async fn open(self, target: &str) -> Result<()> {
        match self {
            Os::Mac if !target.contains(['/', ':']) => run("open", &["-a", target]).await?,
            Os::Mac => run("open", &[target]).await?,
            _ if target.contains(['/', ':', '.']) => run("xdg-open", &[target]).await?,
            // A bare name is a program to start; it keeps running after this call.
            _ => {
                crate::child_env::async_command(target)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .with_context(|| format!("cannot start `{target}`"))?;
                String::new()
            }
        };
        Ok(())
    }

    /// A region of the screen at full resolution, scaled down only to fit the image limit.
    async fn zoom(self, a: &Act, scale: f64) -> Result<(Vec<u8>, u32, u32)> {
        let need = |v: Option<f64>, n: &str| v.with_context(|| format!("zoom needs {n}"));
        let (x0, y0, x1, y1) = (need(a.x, "x")?, need(a.y, "y")?, need(a.to_x, "to_x")?, need(a.to_y, "to_y")?);
        let (x, y) = ((x0.min(x1) * scale).round() as i64, (y0.min(y1) * scale).round() as i64);
        let (w, h) = (((x1 - x0).abs() * scale).round().max(1.0) as i64, ((y1 - y0).abs() * scale).round().max(1.0) as i64);
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("zoom.png");
        let path = file.to_str().context("temporary path is not UTF-8")?;
        match self {
            Os::X11 => run("import", &["-window", "root", "-crop", &format!("{w}x{h}+{x}+{y}"), "+repage", path]).await.map(drop)?,
            Os::Wayland => run("grim", &["-g", &format!("{x},{y} {w}x{h}"), path]).await.map(drop)?,
            Os::Mac => run("screencapture", &["-x", "-R", &format!("{x},{y},{w},{h}"), "-t", "png", path]).await.map(drop)?,
        }
        let png = std::fs::read(&file)?;
        let (pw, ph) = png_size(&png).context("the capture is not a PNG")?;
        Ok((png, pw, ph))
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
            Os::Wayland => {
                run("grim", &["-t", "png", path]).await.map_err(|_| anyhow!("screenshots on Wayland need `grim` (wlroots desktops)"))?;
                let (w, h) = png_size(&std::fs::read(&file)?).context("the screenshot is not a PNG")?;
                let fit = format!("{LONG_SIDE}x{LONG_SIDE}>");
                // Without ImageMagick the model works in full-size screen pixels.
                let _ = run("convert", &[path, "-resize", &fit, path]).await;
                (f64::from(w), f64::from(h))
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
            (Os::Wayland, "click" | "move" | "drag") => {
                let (x, y) = at(a.x, a.y)?;
                let ydo = |args: Vec<String>| async move {
                    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    run("ydotool", &refs)
                        .await
                        .map_err(|e| anyhow!("{e:#}; mouse control on Wayland needs `ydotool` with `ydotoold` running"))
                };
                ydo(vec!["mousemove".into(), "--absolute".into(), "-x".into(), x, "-y".into(), y]).await?;
                match a.action.as_str() {
                    "click" => {
                        let code = match button {
                            3 => "0xC1",
                            2 => "0xC2",
                            _ => "0xC0",
                        };
                        let repeat = if a.double { "2" } else { "1" };
                        ydo(vec!["click".into(), "--repeat".into(), repeat.into(), code.into()]).await?;
                    }
                    "drag" => {
                        let (tx, ty) = at(a.to_x, a.to_y)?;
                        ydo(vec!["click".into(), "0x40".into()]).await?;
                        ydo(vec!["mousemove".into(), "--absolute".into(), "-x".into(), tx, "-y".into(), ty]).await?;
                        ydo(vec!["click".into(), "0x80".into()]).await?;
                    }
                    _ => {}
                }
            }
            (Os::Wayland, "scroll") => {
                let (x, y) = at(a.x, a.y)?;
                run("ydotool", &["mousemove", "--absolute", "-x", &x, "-y", &y]).await?;
                let n = i64::from(a.amount.unwrap_or(3).clamp(1, 50));
                let (dx, dy) = match a.direction.as_deref().unwrap_or("down") {
                    "up" => (0, -n),
                    "down" => (0, n),
                    "left" => (-n, 0),
                    "right" => (n, 0),
                    d => bail!("unknown direction `{d}`"),
                };
                run("ydotool", &["mousemove", "--wheel", "-x", &dx.to_string(), "-y", &dy.to_string()]).await?;
            }
            (Os::Wayland, "type") => {
                run("wtype", &["--", a.text.as_deref().context("needs text")?])
                    .await
                    .map_err(|e| anyhow!("{e:#}; typing on Wayland needs `wtype`"))?;
            }
            (Os::Wayland, "key") => {
                let keys = a.keys.as_deref().context("needs keys")?;
                let mut parts: Vec<&str> = keys.split('+').map(str::trim).collect();
                let key = parts.pop().context("needs a key")?;
                let mut argv: Vec<String> = Vec::new();
                for m in &parts {
                    argv.extend(["-M".into(), wayland_mod(m)?]);
                }
                argv.extend(["-k".into(), key.into()]);
                for m in parts.iter().rev() {
                    argv.extend(["-m".into(), wayland_mod(m)?]);
                }
                let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
                run("wtype", &refs).await?;
            }
            (_, other) => bail!("unknown action `{other}`"),
        }
        Ok(())
    }
}

async fn run(program: &str, argv: &[&str]) -> Result<String> {
    let out = crate::child_env::async_command(program)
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

fn wayland_mod(m: &str) -> Result<String> {
    Ok(match m.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "ctrl",
        "shift" => "shift",
        "alt" | "option" => "alt",
        "super" | "cmd" | "meta" | "logo" => "logo",
        other => bail!("unknown modifier `{other}`"),
    }
    .into())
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

#[cfg(test)]
mod desktop {
    use super::*;

    /// Needs an X display with xdotool and ImageMagick:
    /// `Xvfb :99 & DISPLAY=:99 cargo test computer::desktop -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn drives_an_x11_display() {
        let dir = tempfile::tempdir().unwrap();
        let cx = super::super::test_ctx(dir.path());
        let c = Computer::new();
        let shot = c.run(json!({"action": "screenshot"}), &cx).await.unwrap();
        assert!(shot.image.is_some(), "{}", shot.content);
        println!("{}", shot.content);
        let scale = *c.scale.lock().unwrap();
        assert!((scale - 1.25).abs() < 0.01, "a 1600x1000 screen is shown at 1280x800: {scale}");
        for input in [
            json!({"action": "move", "x": 200, "y": 150}),
            json!({"action": "click", "x": 10, "y": 10}),
            json!({"action": "type", "text": "hello"}),
            json!({"action": "key", "keys": "ctrl+a"}),
            json!({"action": "wait", "seconds": 0.2}),
            json!({"action": "scroll", "x": 50, "y": 50, "direction": "down", "amount": 2}),
        ] {
            let o = c.run(input.clone(), &cx).await.unwrap();
            assert!(!o.error && o.image.is_some(), "{input}: {}", o.content);
        }
        let z = c.run(json!({"action": "zoom", "x": 0, "y": 0, "to_x": 100, "to_y": 50}), &cx).await.unwrap();
        println!("{}", z.content);
        assert!(z.image.is_some() && z.content.starts_with("Zoomed region attached (125x63)"), "{}", z.content);
    }
}
