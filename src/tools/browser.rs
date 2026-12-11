//! `browser`: drive Eviq's own headless Chrome (see `crate::browser`).

use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, args, clip, spec, str_arg};
use crate::message::ToolSpec;

const MAX_PAGE: usize = 16_000;

#[derive(Default)]
pub struct Browser {
    #[cfg(unix)]
    captcha_timeout: Option<std::time::Duration>,
}

#[cfg(unix)]
impl Browser {
    pub(crate) fn desktop(timeout: u64) -> Self {
        Self { captcha_timeout: Some(std::time::Duration::from_secs(timeout.clamp(1, 900))) }
    }
}

#[derive(Deserialize)]
struct Args {
    action: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, rename = "ref")]
    target: Option<u64>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    pages: Option<f64>,
    name: Option<String>,
    role: Option<String>,
    fallback_url: Option<String>,
}

impl Tool for Browser {
    fn spec(&self) -> ToolSpec {
        spec(
            "browser",
            "Use Eviq's own Chrome, a real headless browser with a profile of its own, for pages that need \
             JavaScript, clicks, forms or a signed-in session. `open` (url) loads a page and returns it as \
             Markdown where links and controls carry refs like `[#12 button: Sign in]`. `click` (ref), `type` \
             (ref, text, clear), `press` (key: Enter, Tab, Escape, arrows, PageDown…), `scroll` (pages; negative \
             scrolls up), `back` and `snapshot` return the page after acting; `screenshot` returns an image. \
             `accessibility` lists accessible names and roles in the main document; `click_named` (name, role) \
             clicks an exact, unique control. Fall back to refs when controls are ambiguous. \
             `login` fills the user's saved login for the current site; you never see the password, and if none \
             is saved, ask the user to add one with /chrome. Prefer `fetch` for static pages. \
             For `open`, optionally supply a different website as `fallback_url` in case of a CAPTCHA timeout. Never solve CAPTCHAs.",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["open", "snapshot", "click", "type", "press", "scroll", "back", "screenshot", "login", "accessibility", "click_named"]},
                    "url": {"type": "string"},
                    "fallback_url": {"type": "string", "description": "Alternative HTTP(S) source for open if CAPTCHA handoff times out"},
                    "ref": {"type": "integer", "description": "Element number from the latest page, e.g. 12 for [#12 …]"},
                    "text": {"type": "string"},
                    "name": {"type": "string", "description": "Exact accessible name for click_named"},
                    "role": {"type": "string", "description": "Exact Chrome accessibility role for click_named"},
                    "clear": {"type": "boolean", "description": "With type: replace what the field holds"},
                    "key": {"type": "string"},
                    "pages": {"type": "number", "description": "With scroll: screens to move, default 1"}
                },
                "required": ["action"]
            }),
        )
    }

    fn effect(&self, input: &Value) -> Effect {
        #[cfg(unix)]
        if self.captcha_timeout.is_some() {
            return Effect::Exec;
        }
        match str_arg(input, "action") {
            "snapshot" | "screenshot" | "scroll" | "back" | "accessibility" => Effect::Read,
            _ => Effect::Exec,
        }
    }

    fn title(&self, input: &Value) -> String {
        let action = str_arg(input, "action");
        let target = input.get("ref").and_then(Value::as_u64).map(|r| format!(" #{r}")).unwrap_or_default();
        match action {
            "open" => format!("browser open {}", str_arg(input, "url")),
            "type" => format!("browser type{target} {:?}", clip(str_arg(input, "text"), 40)),
            "press" => format!("browser press {}", str_arg(input, "key")),
            "click_named" => format!("browser click {} {:?}", str_arg(input, "role"), str_arg(input, "name")),
            _ => format!("browser {action}{target}"),
        }
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: Args = args(input)?;
            let action = a.action.clone();
            let need =
                |v: Option<u64>| v.ok_or_else(|| anyhow::anyhow!("`{action}` needs `ref`, the number of an element in the latest page"));
            let target = if matches!(a.action.as_str(), "click" | "type") { Some(need(a.target)?) } else { None };
            if a.action == "click_named" && [a.name.as_deref(), a.role.as_deref()].into_iter().any(|value| value.is_none_or(str::is_empty))
            {
                bail!("`click_named` needs both name and role");
            }
            if a.action == "open" {
                let url = a.url.as_deref().unwrap_or("");
                if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file://")) {
                    bail!("`open` needs an http, https or file URL");
                }
            }
            let session = cx.session_id.clone();
            #[cfg(unix)]
            let timeout = self.captcha_timeout;
            #[cfg(unix)]
            let cancel = cx.cancel.clone();
            #[cfg(unix)]
            let alternate = match a.fallback_url.as_deref() {
                Some(url) if a.action == "open" => Some(crate::browser::captcha::fallback_url(a.url.as_deref().unwrap_or(""), url)?),
                Some(_) => bail!("fallback_url is only valid for open"),
                None => None,
            };
            #[cfg(not(unix))]
            if a.fallback_url.is_some() {
                bail!("CAPTCHA handoff is unavailable on this platform");
            }
            let done = tokio::task::spawn_blocking(move || {
                crate::browser::with(&session, |b| {
                    let mut note = String::new();
                    #[cfg(unix)]
                    if a.action != "open" {
                        note = handoff(b, timeout, &cancel, None)?;
                    }
                    match a.action.as_str() {
                        "open" => b.open(a.url.as_deref().unwrap_or(""))?,
                        "click" => b.click(target.unwrap_or(0))?,
                        "click_named" => {
                            b.click_accessible(a.name.as_deref().unwrap_or_default(), a.role.as_deref().unwrap_or_default())?
                        }
                        "accessibility" => return Ok((String::new(), "Accessibility tree".into(), b.accessibility()?, None)),
                        "type" => b.type_text(target.unwrap_or(0), a.text.as_deref().unwrap_or(""), a.clear)?,
                        "press" => b.press(a.key.as_deref().unwrap_or("Enter"))?,
                        "scroll" => b.scroll(a.pages.unwrap_or(1.0))?,
                        "back" => b.back()?,
                        "login" => note = b.login()?,
                        "snapshot" => {}
                        "screenshot" => return Ok((String::new(), String::new(), String::new(), Some(b.screenshot()?))),
                        other => bail!("unknown action `{other}`"),
                    }
                    #[cfg(unix)]
                    {
                        let handoff = handoff(b, timeout, &cancel, alternate.as_ref())?;
                        if !handoff.is_empty() {
                            note = handoff;
                        }
                    }
                    let (title, url, md) = b.snapshot()?;
                    Ok((note, title, format!("{url}\n\n{}", clip(&md, MAX_PAGE)), None))
                })
            })
            .await??;
            let (note, title, page, shot) = done;
            if let Some(png) = shot {
                return Ok(Outcome {
                    image: Some(("image/png".into(), png)),
                    ..Outcome::ok("Screenshot of the page attached.", "browser screenshot")
                });
            }
            let content = if note.is_empty() { format!("# {title}\n{page}") } else { format!("{note}\n\n# {title}\n{page}") };
            let summary = format!("browser {} → {}", action, if title.is_empty() { "page" } else { &title });
            let summary = if note.starts_with("Human verification timed out.") { format!("{summary} · {note}") } else { summary };
            Ok(Outcome::ok(content, summary))
        })
    }
}

#[cfg(unix)]
fn handoff(
    browser: &crate::browser::Browser,
    timeout: Option<std::time::Duration>,
    cancel: &crate::cancel::Cancel,
    alternate: Option<&reqwest::Url>,
) -> Result<String> {
    use crate::browser::captcha::{Resolution, detected, wait};

    if !detected(browser)? {
        return Ok(String::new());
    }
    let Some(timeout) = timeout else {
        bail!("Human verification is required. Use a different source or open the page from Eviq Desktop to request manual handoff.");
    };
    match wait(browser, timeout, cancel)? {
        Resolution::Unblocked => Ok(String::new()),
        Resolution::Skipped => bail!("Human verification was skipped. Use a different source."),
        Resolution::Expired => {
            let Some(alternate) = alternate else {
                bail!("Human verification timed out. Use a different source.");
            };
            let note =
                format!("Human verification timed out. Switched to the approved alternative on {}.", alternate.host_str().unwrap_or(""));
            browser
                .open(alternate.as_str())
                .map_err(|err| anyhow::anyhow!("Human verification timed out. The approved alternative failed: {err}"))?;
            crate::desktop::emit(&json!({"type":"notice", "text": note}));
            if detected(browser)? {
                bail!("{note} The alternative also requires human verification; no further browser action ran.");
            }
            Ok(note)
        }
    }
}
