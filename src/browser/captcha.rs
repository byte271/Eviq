use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::json;

use super::Browser;

static NEXT_CHALLENGE: AtomicU64 = AtomicU64::new(1);

const CHALLENGE: &str = r#"(() => {
  const visible = e => !!e && e.getClientRects().length > 0;
  const fullPage = /^(just a moment[.!…]*|attention required[!.]*|verify (that )?you are human|captcha|robot check)$/i
    .test(document.title.trim());
  const widget = [...document.querySelectorAll('iframe')].some(e => {
    if (!visible(e)) return false;
    try {
      const url = new URL(e.src, location.href);
      return (['www.google.com','www.recaptcha.net'].includes(url.hostname) && url.pathname.startsWith('/recaptcha/'))
        || (url.hostname === 'newassets.hcaptcha.com' && url.pathname.includes('hcaptcha'))
        || (url.hostname === 'challenges.cloudflare.com' && url.pathname.startsWith('/cdn-cgi/challenge-platform/'));
    } catch (_) { return false; }
  });
  return (fullPage && (!!document.body && document.body.innerText.length < 3000)) || widget
    || visible(document.querySelector('#challenge-running, #challenge-stage, #captcha-challenge'));
})()"#;

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Input {
    Click { x: f64, y: f64 },
    Key { key: String },
    Refresh,
    Skip,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resolution {
    Unblocked,
    Expired,
    Skipped,
}

pub(crate) fn detected(browser: &Browser) -> Result<bool> {
    browser.eval(CHALLENGE)?.as_bool().ok_or_else(|| anyhow::anyhow!("Could not check the page for human verification."))
}

pub(crate) fn fallback_url(primary: &str, fallback: &str) -> Result<reqwest::Url> {
    let primary = reqwest::Url::parse(primary)?;
    let fallback = reqwest::Url::parse(fallback)?;
    if !matches!(fallback.scheme(), "http" | "https")
        || !fallback.username().is_empty()
        || fallback.password().is_some()
        || fallback.host_str().is_none()
        || primary.host_str() == fallback.host_str()
    {
        bail!("The CAPTCHA alternative must be an HTTP(S) URL on a different host without embedded credentials.");
    }
    Ok(fallback)
}

pub(crate) fn wait(browser: &Browser, timeout: Duration, cancel: &crate::cancel::Cancel) -> Result<Resolution> {
    let deadline = Instant::now() + timeout;
    let view = browser.eval("({width: innerWidth, height: innerHeight, host: location.hostname})")?;
    let width = view["width"].as_u64().filter(|&n| n > 0 && n <= 4096).unwrap_or(1280);
    let height = view["height"].as_u64().filter(|&n| n > 0 && n <= 4096).unwrap_or(900);
    let png = browser.screenshot()?;
    let id = NEXT_CHALLENGE.fetch_add(1, Ordering::Relaxed);
    crate::desktop::emit(&json!({
        "type": "captcha_start", "png": png, "width": width, "height": height,
        "id": id, "host": view["host"].as_str().unwrap_or(""), "timeout": timeout.as_secs()
    }));
    let finish = || crate::desktop::emit(&json!({"type":"captcha_end"}));
    let result = (|| {
        let mut refresh = Instant::now();
        loop {
            if cancel.is_fired() {
                return Ok(Resolution::Skipped);
            }
            if Instant::now() >= deadline {
                return Ok(Resolution::Expired);
            }
            let mut ready = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
            // SAFETY: poll borrows one initialized descriptor entry for this call.
            let rc = unsafe { libc::poll(&mut ready, 1, 250) };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                bail!("Could not wait for CAPTCHA input.");
            }
            let mut changed = false;
            if ready.revents & libc::POLLIN != 0 {
                let frame = crate::desktop::read_input_frame(2_048)?;
                if frame["type"] == "captcha_input"
                    && frame["id"] == id
                    && let Ok(input) = serde_json::from_value::<Input>(frame["control"].clone())
                {
                    changed = true;
                    match input {
                        Input::Skip => return Ok(Resolution::Skipped),
                        Input::Refresh => {}
                        Input::Click { x, y } if (0.0..width as f64).contains(&x) && (0.0..height as f64).contains(&y) => {
                            browser.click_at(x, y)?;
                        }
                        Input::Key { key } if key.chars().count() == 1 && !key.chars().any(char::is_control) => {
                            browser.call("Input.insertText", json!({"text":key}))?;
                        }
                        Input::Key { key }
                            if matches!(
                                key.as_str(),
                                "Enter"
                                    | "Tab"
                                    | "Backspace"
                                    | "Delete"
                                    | "ArrowUp"
                                    | "ArrowDown"
                                    | "ArrowLeft"
                                    | "ArrowRight"
                                    | "PageUp"
                                    | "PageDown"
                                    | "Home"
                                    | "End"
                            ) =>
                        {
                            browser.press(&key)?
                        }
                        _ => changed = false,
                    }
                }
            } else if ready.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return Ok(Resolution::Skipped);
            }
            if changed || refresh.elapsed() >= Duration::from_secs(1) {
                refresh = Instant::now();
                if !detected(browser)? {
                    return Ok(Resolution::Unblocked);
                }
                crate::desktop::emit(&json!({"type":"captcha_frame", "png":browser.screenshot()?}));
            }
        }
    })();
    finish();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_is_a_distinct_http_source_without_credentials() {
        let primary = "https://one.example/docs";
        for url in ["https://one.example:444/else", "file:///tmp/a", "https://name:pass@two.example/"] {
            assert!(fallback_url(primary, url).is_err());
        }
        assert_eq!(fallback_url(primary, "https://two.example/else").unwrap().host_str(), Some("two.example"));
    }
}
