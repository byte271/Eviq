//! Eviq's own Chrome: a real headless browser in a profile of its own, driven over the DevTools
//! protocol through a pipe (`--remote-debugging-pipe`), so no debugging port is open and no other
//! program can drive it. Pages come back as Markdown with numbered element refs; actions address
//! those refs. Saved logins are filled into pages without the model ever seeing a password.

use std::collections::HashMap;
#[cfg(unix)]
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(unix)]
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(unix)]
use std::{os::fd::FromRawFd, os::unix::process::CommandExt};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(unix)]
pub(crate) mod captcha;

/// Where the browser keeps its profile, and Chrome for Testing when Eviq installed it.
pub fn home() -> Result<PathBuf> {
    Ok(crate::config::data_dir()?.join("browser"))
}

fn profile() -> Result<PathBuf> {
    Ok(home()?.join("profile"))
}

#[cfg(windows)]
pub fn find() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "linux")]
pub fn find() -> Option<PathBuf> {
    const NAME: &str = "chrome-headless-shell";
    if let Some(path) = std::env::var_os("EVIQ_CHROME") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    home()
        .ok()
        .and_then(|dir| std::fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path().join(NAME)).find(|path| path.is_file()))
        .or_else(|| std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(NAME)).find(|path| path.is_file()))
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn find() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("EVIQ_CHROME").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Ok(dir) = home() {
        for name in ["chrome-headless-shell", "chrome", "Google Chrome for Testing"] {
            if let Some(p) = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path().join(name)).find(|p| p.is_file()) {
                return Some(p);
            }
        }
    }
    let mac = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];
    if let Some(p) = mac.iter().map(PathBuf::from).find(|p| p.is_file()) {
        return Some(p);
    }
    let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome", "microsoft-edge"];
    let path = std::env::var_os("PATH")?;
    names.iter().find_map(|n| std::env::split_paths(&path).map(|d| d.join(n)).find(|p| p.is_file()))
}

/// A DevTools connection over the two pipes Chrome reads (fd 3) and writes (fd 4).
struct Cdp {
    child: Child,
    to: Mutex<std::fs::File>,
    next: AtomicU64,
    waiting: Arc<Mutex<HashMap<u64, Sender<Value>>>>,
}

#[cfg(target_os = "linux")]
fn pipe() -> Result<(i32, i32)> {
    let mut fds = [0i32; 2];
    // SAFETY: pipe2 fills both descriptors and atomically marks them close-on-exec.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        bail!("pipe2: {}", std::io::Error::last_os_error());
    }
    Ok((fds[0], fds[1]))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn pipe() -> Result<(i32, i32)> {
    let mut fds = [0i32; 2];
    // SAFETY: pipe fills both descriptors. macOS has no atomic close-on-exec pipe creation API;
    // the flag is applied before Chrome or any pipe user is started.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        bail!("pipe: {}", std::io::Error::last_os_error());
    }
    for fd in fds {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            let e = std::io::Error::last_os_error();
            unsafe {
                libc::close(fds[0]);
                libc::close(fds[1]);
            }
            bail!("pipe close-on-exec: {e}");
        }
    }
    Ok((fds[0], fds[1]))
}

impl Cdp {
    #[cfg(windows)]
    fn launch(_: &Path, _: &Path, _: &str) -> Result<Self> {
        bail!("the private Chrome debugging transport is unavailable on Windows");
    }

    #[cfg(unix)]
    fn launch(exe: &Path, profile: &Path, agent_session: &str) -> Result<Self> {
        std::fs::create_dir_all(profile)?;
        let mut args = [
            "--headless=new",
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-default-apps",
            "--password-store=basic",
            "--hide-scrollbars",
            "--mute-audio",
            "--window-size=1280,900",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(format!("--user-data-dir={}", profile.display()));
        #[cfg(not(target_os = "linux"))]
        if unsafe { libc::geteuid() } == 0 {
            args.push("--no-sandbox".into());
        }
        args.push("about:blank".into());
        #[cfg(target_os = "linux")]
        let mut cmd = {
            let directory = home()?.canonicalize()?;
            let launch =
                crate::network::Launch { program: exe.to_str().context("Chrome path is not UTF-8")?.to_owned(), args, chrome: true };
            #[cfg(not(test))]
            let core = std::env::current_exe()?;
            #[cfg(test)]
            let core = std::env::var_os("EVIQ_TEST_CORE").context("set EVIQ_TEST_CORE to a built Eviq binary")?;
            let mut cmd = crate::child_env::command(core);
            cmd.arg("__sandbox")
                .arg(directory)
                .args(["3", "all", ""])
                .arg(serde_json::to_string(&launch)?)
                .env("EVIQ_MANAGED_NETWORK_DIR", crate::config::data_dir()?.join("network"))
                .env("EVIQ_MANAGED_NETWORK_SESSION", agent_session)
                .env("EVIQ_MANAGED_NETWORK_TOOL", "browser")
                .env("EVIQ_MANAGED_CHILD_XDG_CONFIG_HOME", profile.join("xdg-config"))
                .env("EVIQ_MANAGED_CHILD_XDG_CACHE_HOME", profile.join("xdg-cache"))
                .env("EVIQ_MANAGED_NETWORK_COMMAND", exe);
            cmd
        };
        #[cfg(not(target_os = "linux"))]
        let mut cmd = {
            let _ = agent_session;
            let mut cmd = crate::child_env::command(exe);
            cmd.args(args);
            cmd
        };
        let (chrome_reads, we_write) = pipe()?;
        let (we_read, chrome_writes) = pipe()?;
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(if cfg!(test) { Stdio::inherit() } else { Stdio::null() });
        // SAFETY: only async-signal-safe calls between fork and exec. The pipe ends move to the
        // descriptors Chrome expects. They are first copied above 10, because an end that already
        // is fd 3 or 4 would otherwise keep close-on-exec (dup2 onto itself changes nothing) or be
        // overwritten by the other.
        unsafe {
            cmd.pre_exec(move || {
                let (a, b) = (libc::fcntl(chrome_reads, libc::F_DUPFD, 10), libc::fcntl(chrome_writes, libc::F_DUPFD, 10));
                if a < 0 || b < 0 || libc::dup2(a, 3) < 0 || libc::dup2(b, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(a);
                libc::close(b);
                Ok(())
            });
        }
        let child = cmd.process_group(0).spawn().with_context(|| format!("starting {}", exe.display()))?;
        crate::reaper::track(Some(child.id()));
        // SAFETY: these descriptors were just created and are owned here only.
        unsafe {
            libc::close(chrome_reads);
            libc::close(chrome_writes);
        }
        let to = unsafe { std::fs::File::from_raw_fd(we_write) };
        let mut from = unsafe { std::fs::File::from_raw_fd(we_read) };
        let waiting: Arc<Mutex<HashMap<u64, Sender<Value>>>> = Arc::default();
        let w = waiting.clone();
        std::thread::Builder::new().name("eviq-browser".into()).spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 65536];
            while let Ok(n) = from.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(end) = buf.iter().position(|b| *b == 0) {
                    let msg: Vec<u8> = buf.drain(..=end).collect();
                    let Ok(v) = serde_json::from_slice::<Value>(&msg[..msg.len() - 1]) else { continue };
                    if let Some(id) = v.get("id").and_then(Value::as_u64)
                        && let Some(tx) = w.lock().unwrap_or_else(|e| e.into_inner()).remove(&id)
                    {
                        let _ = tx.send(v);
                    }
                }
            }
            // Chrome is gone: wake everyone still waiting.
            w.lock().unwrap_or_else(|e| e.into_inner()).clear();
        })?;
        Ok(Self { child, to: Mutex::new(to), next: AtomicU64::new(1), waiting })
    }

    fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let (tx, rx) = channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let mut bytes = serde_json::to_vec(&msg)?;
        bytes.push(0);
        self.to.lock().unwrap_or_else(|e| e.into_inner()).write_all(&bytes).context("Chrome is not running")?;
        let v = rx.recv_timeout(Duration::from_secs(45)).map_err(|_| anyhow!("Chrome did not answer {method}"))?;
        if let Some(e) = v.get("error") {
            bail!("{method}: {}", e.get("message").and_then(Value::as_str).unwrap_or("failed"));
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        crate::reaper::untrack(Some(self.child.id()));
    }
}

pub struct Browser {
    cdp: Cdp,
    session: String,
    agent_session: String,
}

static BROWSER: Mutex<Option<Browser>> = Mutex::new(None);

/// Runs `f` with the browser, starting it first if needed.
pub fn with<T>(agent_session: &str, f: impl FnOnce(&Browser) -> Result<T>) -> Result<T> {
    let mut slot = BROWSER.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|b| b.agent_session != agent_session || b.cdp.call("Browser.getVersion", json!({}), None).is_err()) {
        *slot = None;
    }
    if slot.is_none() {
        let exe = find().ok_or_else(|| {
            if cfg!(target_os = "linux") {
                anyhow!("no Chrome Headless Shell found. Run /chrome and choose install, or set EVIQ_CHROME to chrome-headless-shell")
            } else {
                anyhow!("no Chrome found. Run /chrome and choose install, install Chrome or Chromium, or set EVIQ_CHROME to its path")
            }
        })?;
        let browser = Browser::start(&exe, agent_session);
        #[cfg(target_os = "linux")]
        let browser = browser.context("managed Chrome failed to start; use Chrome Headless Shell, not the full Chrome executable");
        *slot = Some(browser?);
    }
    f(slot.as_ref().expect("started"))
}

/// Closes the browser if it is running, e.g. before clearing its profile.
pub fn close() {
    *BROWSER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

const SNAPSHOT: &str = r#"(() => {
  const pick = 'a[href],button,input,textarea,select,summary,[role=button],[role=link],[role=checkbox],[role=radio],[role=tab],[role=menuitem],[role=option],[role=switch],[contenteditable=""],[contenteditable=true],[onclick]';
  document.querySelectorAll('[data-eviq-ref]').forEach(e => e.removeAttribute('data-eviq-ref'));
  let n = 0;
  for (const el of document.querySelectorAll(pick)) {
    const r = el.getBoundingClientRect();
    const st = getComputedStyle(el);
    if ((r.width === 0 && r.height === 0) || st.visibility === 'hidden' || st.display === 'none') continue;
    el.setAttribute('data-eviq-ref', String(++n));
  }
  for (const el of document.querySelectorAll('input,textarea')) {
    if (el.type !== 'password' && el.value) el.setAttribute('value', el.value);
    if ((el.type === 'checkbox' || el.type === 'radio') && el.checked) el.setAttribute('checked', '');
  }
  return {title: document.title, url: location.href, html: document.documentElement.outerHTML};
})()"#;

impl Browser {
    fn start(exe: &Path, agent_session: &str) -> Result<Self> {
        let cdp = Cdp::launch(exe, &profile()?, agent_session)?;
        let targets = cdp.call("Target.getTargets", json!({}), None)?;
        let page = targets["targetInfos"]
            .as_array()
            .and_then(|t| t.iter().find(|t| t["type"] == "page"))
            .and_then(|t| t["targetId"].as_str())
            .map(str::to_string);
        let target = match page {
            Some(t) => t,
            None => cdp.call("Target.createTarget", json!({"url": "about:blank"}), None)?["targetId"].as_str().unwrap_or("").to_string(),
        };
        let attached = cdp.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None)?;
        let session = attached["sessionId"].as_str().context("no page session")?.to_string();
        cdp.call("Page.enable", json!({}), Some(&session))?;
        Ok(Self { cdp, session, agent_session: agent_session.into() })
    }

    fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.cdp.call(method, params, Some(&self.session))
    }

    fn eval(&self, js: &str) -> Result<Value> {
        let r = self.call("Runtime.evaluate", json!({"expression": js, "returnByValue": true, "awaitPromise": true}))?;
        if let Some(e) = r.get("exceptionDetails") {
            bail!("page script failed: {}", e["exception"]["description"].as_str().or(e["text"].as_str()).unwrap_or("error"));
        }
        Ok(r["result"]["value"].clone())
    }

    /// Waits until the page has loaded and gone quiet briefly.
    fn settle(&self) {
        let start = Instant::now();
        std::thread::sleep(Duration::from_millis(250));
        while start.elapsed() < Duration::from_secs(15) {
            if self.eval("document.readyState").ok().as_ref().and_then(Value::as_str) == Some("complete") {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    pub fn open(&self, url: &str) -> Result<()> {
        let r = self.call("Page.navigate", json!({"url": url}))?;
        if let Some(e) = r.get("errorText").and_then(Value::as_str) {
            bail!("could not open {url}: {e}");
        }
        self.settle();
        Ok(())
    }

    pub fn back(&self) -> Result<()> {
        self.eval("history.back()")?;
        self.settle();
        Ok(())
    }

    /// The page as Markdown, with refs on what can be clicked or typed into.
    pub fn snapshot(&self) -> Result<(String, String, String)> {
        let v = self.eval(SNAPSHOT)?;
        let url = v["url"].as_str().unwrap_or("").to_string();
        let base = reqwest::Url::parse(&url).ok();
        let md = crate::html::to_markdown(v["html"].as_str().unwrap_or(""), base.as_ref(), true);
        Ok((v["title"].as_str().unwrap_or("").to_string(), url, crate::redact::redact(&md)))
    }

    fn accessibility_nodes(&self) -> Result<Vec<Value>> {
        let mut tree = self.call("Accessibility.getFullAXTree", json!({}))?;
        let nodes = tree["nodes"].as_array_mut().context("Chrome returned no accessibility tree")?;
        Ok(std::mem::take(nodes))
    }

    pub fn accessibility(&self) -> Result<String> {
        let nodes: Vec<_> = self
            .accessibility_nodes()?
            .into_iter()
            .filter(|node| node["ignored"] == false && node["backendDOMNodeId"].is_u64())
            .filter_map(|node| {
                let name = node["name"]["value"].as_str().filter(|name| !name.is_empty())?;
                let role = node["role"]["value"].as_str()?;
                Some(json!({"name": crate::tools::clip(name, 200), "role": role}))
            })
            .take(100)
            .collect();
        Ok(crate::redact::redact(&serde_json::to_string(&nodes)?))
    }

    pub fn click_accessible(&self, name: &str, role: &str) -> Result<()> {
        let id = accessible_target(&self.accessibility_nodes()?, name, role)?;
        let target = json!({"backendNodeId": id});
        self.call("DOM.scrollIntoViewIfNeeded", target.clone())?;
        let box_model = self.call("DOM.getBoxModel", target)?;
        let quad = box_model["model"]["content"].as_array().filter(|quad| quad.len() == 8).context("element has no content box")?;
        let (x, y) = quad
            .as_chunks::<2>()
            .0
            .iter()
            .try_fold((0.0, 0.0), |(x, y), point| Some((x + point[0].as_f64()?, y + point[1].as_f64()?)))
            .context("invalid element content box")?;
        let (x, y) = (x / 4.0, y / 4.0);
        let hit =
            self.call("DOM.getNodeForLocation", json!({"x": x.round() as i64, "y": y.round() as i64, "ignorePointerEventsNone": false}))?;
        anyhow::ensure!(hit["backendNodeId"] == id, "the element center does not hit the selected control; use a fresh browser snapshot");
        self.click_at(x, y)
    }

    fn center(&self, r: u64) -> Result<(f64, f64)> {
        let js = format!(
            "(() => {{ const el = document.querySelector('[data-eviq-ref=\"{r}\"]'); if (!el) return null; \
             el.scrollIntoView({{block: 'center', inline: 'center'}}); const b = el.getBoundingClientRect(); \
             return [b.left + b.width / 2, b.top + b.height / 2]; }})()"
        );
        let v = self.eval(&js)?;
        let p = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| anyhow!("no element #{r} on the page; take a new snapshot"))?;
        Ok((p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0)))
    }

    pub fn click(&self, r: u64) -> Result<()> {
        let (x, y) = self.center(r)?;
        self.click_at(x, y)
    }

    fn click_at(&self, x: f64, y: f64) -> Result<()> {
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            self.call("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1}))?;
        }
        self.settle();
        Ok(())
    }

    pub fn type_text(&self, r: u64, text: &str, clear: bool) -> Result<()> {
        let js = format!(
            "(() => {{ const el = document.querySelector('[data-eviq-ref=\"{r}\"]'); if (!el) return false; el.focus(); \
             if ({clear} && 'value' in el) {{ el.value = ''; el.dispatchEvent(new Event('input', {{bubbles: true}})); }} return true; }})()"
        );
        if self.eval(&js)? != json!(true) {
            bail!("no element #{r} on the page; take a new snapshot");
        }
        self.call("Input.insertText", json!({"text": text}))?;
        Ok(())
    }

    pub fn press(&self, key: &str) -> Result<()> {
        let (k, code, vk, text) = match key.to_ascii_lowercase().as_str() {
            "enter" | "return" => ("Enter", "Enter", 13, "\r"),
            "tab" => ("Tab", "Tab", 9, ""),
            "escape" | "esc" => ("Escape", "Escape", 27, ""),
            "backspace" => ("Backspace", "Backspace", 8, ""),
            "delete" => ("Delete", "Delete", 46, ""),
            "space" => (" ", "Space", 32, " "),
            "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38, ""),
            "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40, ""),
            "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37, ""),
            "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39, ""),
            "pageup" => ("PageUp", "PageUp", 33, ""),
            "pagedown" => ("PageDown", "PageDown", 34, ""),
            "home" => ("Home", "Home", 36, ""),
            "end" => ("End", "End", 35, ""),
            other => {
                bail!("unknown key `{other}`; use Enter, Tab, Escape, Backspace, Delete, Space, arrows, PageUp, PageDown, Home or End")
            }
        };
        let mut down = json!({"type": "keyDown", "key": k, "code": code, "windowsVirtualKeyCode": vk});
        if !text.is_empty() {
            down["text"] = json!(text);
        }
        self.call("Input.dispatchKeyEvent", down)?;
        self.call("Input.dispatchKeyEvent", json!({"type": "keyUp", "key": k, "code": code, "windowsVirtualKeyCode": vk}))?;
        self.settle();
        Ok(())
    }

    pub fn scroll(&self, pages: f64) -> Result<()> {
        self.eval(&format!("window.scrollBy(0, window.innerHeight * {pages})"))?;
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    pub fn screenshot(&self) -> Result<String> {
        let v = self.call("Page.captureScreenshot", json!({"format": "png"}))?;
        v["data"].as_str().map(str::to_string).context("no screenshot")
    }

    /// Fills the saved login for this page's site. The password goes to the page only.
    pub fn login(&self) -> Result<String> {
        let url = self.eval("location.href")?.as_str().unwrap_or("").to_string();
        let host = reqwest::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        let Some(login) = vault::find(&host) else {
            bail!("no saved login for {host}. The user can add one with /chrome; ask them instead of guessing");
        };
        crate::redact::hide(&login.password);
        let js = format!(
            r#"((user, pass) => {{
  const shown = e => e.offsetParent !== null;
  const set = (el, v) => {{
    const d = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value');
    d.set.call(el, v);
    el.dispatchEvent(new Event('input', {{bubbles: true}}));
    el.dispatchEvent(new Event('change', {{bubbles: true}}));
  }};
  const pw = [...document.querySelectorAll('input[type=password]')].find(shown);
  const scope = (pw && pw.form) || document;
  const users = [...scope.querySelectorAll('input')].filter(e => shown(e) && /^(text|email|tel|)$/.test(e.type));
  const user_field = pw ? users.filter(e => e.compareDocumentPosition(pw) & Node.DOCUMENT_POSITION_FOLLOWING).pop() || users[0] : users[0];
  if (user_field && user) set(user_field, user);
  if (pw) set(pw, pass);
  return pw ? (user_field ? 'both' : 'password') : (user_field ? 'user' : 'none');
}})({}, {})"#,
            serde_json::to_string(&login.user)?,
            serde_json::to_string(&login.password)?
        );
        let filled = self.eval(&js)?;
        Ok(match filled.as_str().unwrap_or("none") {
            "both" => format!("Filled the saved login for {} (user {}). Submit the form to sign in.", login.site, login.user),
            "password" => format!("Filled the saved password for {}. Submit the form to sign in.", login.site),
            "user" => format!(
                "Filled the user name for {} ({}); this page asks for the password on a later step. Continue, then call login again.",
                login.site, login.user
            ),
            _ => bail!("this page has no login fields; open the sign-in page first"),
        })
    }
}

/// Logins the user saved for the browser, in a file only they can read. The model never reads
/// this file and never sees a password: `login` fills fields in the page directly.
pub mod vault {
    use super::*;

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
    pub struct Login {
        pub site: String,
        pub user: String,
        pub password: String,
    }

    #[cfg(test)]
    thread_local! {
        pub static DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    fn path() -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(d) = DIR.with(|d| d.borrow().clone()) {
            return Some(d.join("logins.json"));
        }
        crate::config::config_dir().map(|d| d.join("browser").join("logins.json"))
    }

    pub fn list() -> Vec<Login> {
        path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(all: &[Login]) -> Result<()> {
        let p = path().context("no config directory")?;
        std::fs::create_dir_all(p.parent().context("no parent")?)?;
        crate::snapshot::durable_write(&p, &serde_json::to_vec_pretty(all)?, Some(0o600))
    }

    /// `site` is a host such as `github.com`; it also covers its subdomains.
    pub fn add(site: &str, user: &str, password: &str) -> Result<()> {
        let site =
            site.trim().trim_start_matches("https://").trim_start_matches("http://").split('/').next().unwrap_or("").to_ascii_lowercase();
        if site.is_empty() || password.is_empty() {
            bail!("a login needs a site and a password");
        }
        let mut all = list();
        all.retain(|l| !(l.site == site && l.user == user));
        all.push(Login { site, user: user.trim().to_string(), password: password.to_string() });
        save(&all)
    }

    pub fn remove(i: usize) -> Result<Login> {
        let mut all = list();
        if i >= all.len() {
            bail!("no saved login {}", i + 1);
        }
        let gone = all.remove(i);
        save(&all)?;
        Ok(gone)
    }

    pub fn clear() -> Result<()> {
        save(&[])
    }

    /// The login for `host`: an exact site first, then the closest parent domain.
    pub fn find(host: &str) -> Option<Login> {
        let host = host.to_ascii_lowercase();
        let mut all: Vec<Login> = list().into_iter().filter(|l| host == l.site || host.ends_with(&format!(".{}", l.site))).collect();
        all.sort_by_key(|l| std::cmp::Reverse(l.site.len()));
        all.into_iter().next()
    }
}

/// Deletes cookies, storage and caches from the profile; with `all`, the whole profile.
pub fn clear(all: bool) -> Result<String> {
    close();
    let dir = profile()?;
    if all {
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        return Ok("Reset the browser profile: history, cookies, sign-ins and site data are gone.".into());
    }
    let mut removed = 0;
    for sub in [
        "Default/Cookies",
        "Default/Cookies-journal",
        "Default/Network",
        "Default/Local Storage",
        "Default/Session Storage",
        "Default/IndexedDB",
        "Default/Service Worker",
        "Default/Cache",
        "Default/Code Cache",
        "Default/WebStorage",
        "Default/Login Data",
        "Default/Web Data",
    ] {
        let p = dir.join(sub);
        let gone = if p.is_dir() { std::fs::remove_dir_all(&p).is_ok() } else { std::fs::remove_file(&p).is_ok() };
        removed += usize::from(gone);
    }
    Ok(format!("Cleared cookies, sign-in tokens and site data ({removed} stores). Saved logins are kept; remove them separately."))
}

/// What /chrome shows: which Chrome, the profile, and the saved logins.
pub fn status() -> String {
    let chrome = find().map_or("not found (choose install)".into(), |p| p.display().to_string());
    let prof = profile().map(|p| p.display().to_string()).unwrap_or_default();
    let logins = vault::list();
    let mut s = format!("Chrome: {chrome}\nProfile: {prof}\nSaved logins: {}", logins.len());
    for (i, l) in logins.iter().enumerate() {
        s.push_str(&format!("\n  {}. {} — {}", i + 1, l.site, if l.user.is_empty() { "(no user name)" } else { &l.user }));
    }
    s
}

/// Downloads Chrome for Testing's headless shell into Eviq's data directory.
pub async fn install() -> Result<String> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux64",
        ("macos", "aarch64") => "mac-arm64",
        ("macos", "x86_64") => "mac-x64",
        (os, arch) => bail!("Chrome for Testing has no build for {os} {arch}; install Chromium from your package manager"),
    };
    let http = crate::provider::http();
    let index: Value = http
        .get("https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let stable = &index["channels"]["Stable"];
    let version = stable["version"].as_str().unwrap_or("").to_string();
    let url = stable["downloads"]["chrome-headless-shell"]
        .as_array()
        .and_then(|d| d.iter().find(|d| d["platform"] == platform))
        .and_then(|d| d["url"].as_str())
        .context("no download for this platform")?
        .to_string();
    let zip = http.get(&url).send().await?.error_for_status()?.bytes().await?;
    let dir = home()?;
    std::fs::create_dir_all(&dir)?;
    let tmp = tempfile::tempdir_in(&dir)?;
    let archive = tmp.path().join("chrome.zip");
    std::fs::write(&archive, &zip)?;
    let ok =
        crate::child_env::command("unzip").arg("-q").arg(&archive).arg("-d").arg(tmp.path()).status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        bail!("unpacking needs `unzip`; install it and try again");
    }
    let unpacked = tmp.path().join(format!("chrome-headless-shell-{platform}"));
    let dest = dir.join(format!("chrome-headless-shell-{platform}"));
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(&unpacked, &dest)?;
    let exe = dest.join("chrome-headless-shell");
    let out = crate::child_env::command(&exe).arg("--version").output().context("the downloaded Chrome does not run")?;
    Ok(format!("Installed Chrome for Testing {version}: {} ({})", exe.display(), String::from_utf8_lossy(&out.stdout).trim()))
}

fn accessible_target(nodes: &[Value], name: &str, role: &str) -> Result<u64> {
    let mut targets = nodes
        .iter()
        .filter(|node| {
            node["ignored"] == false && node["name"]["value"].as_str() == Some(name) && node["role"]["value"].as_str() == Some(role)
        })
        .filter_map(|node| node["backendDOMNodeId"].as_u64());
    let id = targets.next().context("no element with that exact accessible name and role")?;
    anyhow::ensure!(targets.next().is_none(), "multiple elements share that accessible name and role; use a browser ref");
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_browser_actions_require_a_unique_exposed_dom_node() {
        let button = json!({"ignored":false,"backendDOMNodeId":8,"name":{"value":"Save"},"role":{"value":"button"}});
        let hidden = json!({"ignored":true,"backendDOMNodeId":9,"name":{"value":"Save"},"role":{"value":"button"}});
        assert_eq!(accessible_target(&[button.clone(), hidden], "Save", "button").unwrap(), 8);
        assert!(accessible_target(&[button.clone(), button], "Save", "button").is_err());
        assert!(accessible_target(&[], "Save", "button").is_err());
    }

    #[test]
    fn logins_match_sites_and_subdomains() {
        let dir = tempfile::tempdir().unwrap();
        vault::DIR.with(|d| *d.borrow_mut() = Some(dir.path().to_path_buf()));
        vault::add("https://github.com/login", "alice", "hunter22").unwrap();
        vault::add("example.com", "bob", "pw-1234").unwrap();
        assert_eq!(vault::find("github.com").unwrap().user, "alice");
        assert_eq!(vault::find("gist.github.com").unwrap().user, "alice");
        assert!(vault::find("notgithub.com").is_none());
        #[cfg(unix)]
        {
            let mode = std::fs::metadata(dir.path().join("logins.json")).unwrap().permissions();
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o600);
        }
        assert_eq!(vault::remove(0).unwrap().site, "github.com");
        assert_eq!(vault::list().len(), 1);
        assert!(status().contains("example.com — bob"));
        assert!(!status().contains("pw-1234"), "status never shows passwords");
        vault::clear().unwrap();
        assert!(vault::list().is_empty());
    }

    /// Needs Chrome and a built Eviq core (EVIQ_CHROME and EVIQ_TEST_CORE).
    #[test]
    #[ignore]
    fn drives_a_real_page() {
        let dir = tempfile::tempdir().unwrap();
        unsafe { std::env::set_var("EVIQ_DATA_DIR", dir.path()) };
        #[cfg(target_os = "linux")]
        {
            let network = dir.path().join("network");
            crate::snapshot::create_private_dir(&network).unwrap();
            crate::snapshot::atomic_write(&network.join("rules.json"), br#"{"domains":{"127.0.0.1":"allow"}}"#, Some(0o600)).unwrap();
        }
        let page = dir.path().join("page.html");
        std::fs::write(
            &page,
            r#"<html><head><title>Form</title></head><body><h1>Sign in</h1>
            <form onsubmit="document.body.innerHTML='<p>Welcome '+this.u.value+'</p>'; return false">
            <input name="u" placeholder="email"><input type="password" name="p"><button>Go</button></form></body></html>"#,
        )
        .unwrap();
        with("fixture-session", |b| {
            b.open(&format!("file://{}", page.display()))?;
            let (title, _, md) = b.snapshot()?;
            println!("{title}\n{md}");
            assert!(md.contains("[#1 input: email]"), "{md}");
            b.type_text(1, "ada@example.com", true)?;
            assert!(b.accessibility()?.contains("Go"));
            b.click(3)?;
            let (_, _, after) = b.snapshot()?;
            assert!(after.contains("Welcome ada@example.com"), "{after}");
            assert!(!b.screenshot()?.is_empty());
            b.open(&format!("file://{}", page.display()))?;
            b.click_accessible("Go", "button")?;
            let (_, _, after) = b.snapshot()?;
            assert!(after.contains("Welcome") && !after.contains("button: Go"), "{after}");
            #[cfg(unix)]
            {
                assert!(!captcha::detected(b)?);
                b.eval("document.body.innerHTML = '<div id=captcha-challenge>Verify you are human</div>'")?;
                assert!(captcha::detected(b)?);
                b.eval("document.querySelector('#captcha-challenge').remove()")?;
                assert!(!captcha::detected(b)?);
            }
            Ok(())
        })
        .unwrap();
        // A saved login is filled into a real page served over HTTP, and never returned.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut c in server.incoming().flatten() {
                let mut buf = [0u8; 4096];
                let _ = std::io::Read::read(&mut c, &mut buf);
                let body = r#"<form><input name="u" type="email"><input name="p" type="password"><button>Sign in</button></form>"#;
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        vault::DIR.with(|d| *d.borrow_mut() = Some(dir.path().to_path_buf()));
        vault::add("127.0.0.1", "ada", "pw-9876-secret").unwrap();
        with("fixture-session", |b| {
            b.open(&format!("http://127.0.0.1:{port}/login"))?;
            let note = b.login()?;
            assert!(note.contains("ada") && !note.contains("pw-9876"), "{note}");
            assert_eq!(b.eval("document.querySelector('[name=p]').value")?, json!("pw-9876-secret"));
            assert_eq!(b.eval("document.querySelector('[name=u]').value")?, json!("ada"));
            let (_, _, md) = b.snapshot()?;
            assert!(!md.contains("pw-9876"), "{md}");
            Ok(())
        })
        .unwrap();
        close();
    }
}
