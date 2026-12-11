//! Keybindings. Every action has defaults, and `[keys]` in config.toml replaces the keys of any
//! action, e.g. `send_now = "ctrl+s"` or `newline = ["shift+enter", "alt+enter"]`.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Submit,
    Newline,
    SendNow,
    Interrupt,
    Quit,
    Browse,
    Panel,
    Think,
    Mode,
    Copy,
    Pause,
    Mouse,
    ScrollUp,
    ScrollDown,
    Top,
    Bottom,
    Redraw,
}

impl Action {
    pub const ALL: [Action; 17] = [
        Action::Submit,
        Action::Newline,
        Action::SendNow,
        Action::Interrupt,
        Action::Quit,
        Action::Browse,
        Action::Panel,
        Action::Think,
        Action::Mode,
        Action::Copy,
        Action::Pause,
        Action::Mouse,
        Action::ScrollUp,
        Action::ScrollDown,
        Action::Top,
        Action::Bottom,
        Action::Redraw,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Action::Submit => "submit",
            Action::Newline => "newline",
            Action::SendNow => "send_now",
            Action::Interrupt => "interrupt",
            Action::Quit => "quit",
            Action::Browse => "browse",
            Action::Panel => "panel",
            Action::Think => "think",
            Action::Mode => "mode",
            Action::Copy => "copy",
            Action::Pause => "pause",
            Action::Mouse => "mouse",
            Action::ScrollUp => "scroll_up",
            Action::ScrollDown => "scroll_down",
            Action::Top => "top",
            Action::Bottom => "bottom",
            Action::Redraw => "redraw",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Action::Submit => "send the message (while Eviq works: queue it for after the task)",
            Action::Newline => "insert a line break",
            Action::SendNow => "while Eviq works: hand the message over after its current step",
            Action::Interrupt => "stop the current step",
            Action::Quit => "quit Eviq",
            Action::Browse => "browse blocks to fold, unfold and copy them",
            Action::Panel => "show or hide the task panel",
            Action::Think => "cycle the thinking level",
            Action::Mode => "cycle the permission mode",
            Action::Copy => "copy the last reply",
            Action::Pause => "pause Eviq and freeze its commands, or resume",
            Action::Mouse => "let the mouse select text, or click to fold again",
            Action::ScrollUp => "scroll up",
            Action::ScrollDown => "scroll down",
            Action::Top => "jump to the top",
            Action::Bottom => "jump to the latest output",
            Action::Redraw => "redraw the screen",
        }
    }

    fn defaults(self) -> &'static [&'static str] {
        match self {
            Action::Submit => &["enter"],
            Action::Newline => &["shift+enter", "alt+enter", "ctrl+j"],
            Action::SendNow => &["ctrl+s"],
            Action::Interrupt => &["esc"],
            Action::Quit => &["ctrl+d"],
            Action::Browse => &["ctrl+o"],
            Action::Panel => &["ctrl+b"],
            Action::Think => &["ctrl+t"],
            Action::Mode => &["shift+tab"],
            Action::Copy => &["ctrl+y"],
            Action::Pause => &["ctrl+r"],
            Action::Mouse => &["f2"],
            Action::ScrollUp => &["pageup"],
            Action::ScrollDown => &["pagedown"],
            Action::Top => &["ctrl+home"],
            Action::Bottom => &["ctrl+end"],
            Action::Redraw => &["ctrl+l"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    code: KeyCode,
    mods: KeyModifiers,
}

impl Key {
    pub fn parse(spec: &str) -> Result<Self> {
        let spec = spec.trim().to_ascii_lowercase();
        let mut mods = KeyModifiers::NONE;
        let mut parts: Vec<&str> = spec.split('+').collect();
        // `ctrl++` means ctrl and the plus key.
        if spec.ends_with("++") {
            parts.pop();
            parts.pop();
            parts.push("+");
        }
        let Some(name) = parts.pop().filter(|n| !n.is_empty()) else { bail!("empty key in `{spec}`") };
        for m in parts {
            mods |= match m {
                "ctrl" | "control" | "c" => KeyModifiers::CONTROL,
                "alt" | "option" | "meta" | "m" => KeyModifiers::ALT,
                "shift" | "s" => KeyModifiers::SHIFT,
                "super" | "cmd" => KeyModifiers::SUPER,
                other => bail!("unknown modifier `{other}` in `{spec}`"),
            };
        }
        let code = match name {
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "tab" if mods.contains(KeyModifiers::SHIFT) => {
                mods.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            "tab" => KeyCode::Tab,
            "backtab" => KeyCode::BackTab,
            "space" => KeyCode::Char(' '),
            "backspace" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "insert" => KeyCode::Insert,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" => KeyCode::PageDown,
            f if f.len() >= 2 && f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
                KeyCode::F(f[1..].parse().unwrap_or(1))
            }
            c if c.chars().count() == 1 => KeyCode::Char(c.chars().next().unwrap_or(' ')),
            other => bail!("unknown key `{other}` in `{spec}`"),
        };
        Ok(Self { code, mods })
    }

    fn matches(&self, e: &KeyEvent) -> bool {
        let mut mods = e.modifiers;
        let mut code = e.code;
        // Terminals report shifted letters with or without SHIFT; compare letters case-insensitively.
        if let KeyCode::Char(c) = code {
            code = KeyCode::Char(c.to_ascii_lowercase());
            if c.is_ascii_uppercase() && !self.mods.contains(KeyModifiers::SHIFT) {
                mods.remove(KeyModifiers::SHIFT);
            }
        }
        if code == KeyCode::BackTab {
            mods.remove(KeyModifiers::SHIFT);
        }
        code == self.code && mods == self.mods
    }
}

#[derive(Clone, Debug)]
pub struct KeyMap {
    binds: BTreeMap<Action, (Vec<String>, Vec<Key>)>,
}

impl KeyMap {
    /// Defaults with the user's `[keys]` table applied. Unknown actions and bad key specs are
    /// errors, so a typo never silently disables a key.
    pub fn new(custom: &BTreeMap<String, Vec<String>>) -> Result<Self> {
        let mut binds = BTreeMap::new();
        for a in Action::ALL {
            let specs: Vec<String> = a.defaults().iter().map(|s| s.to_string()).collect();
            let keys = specs.iter().map(|s| Key::parse(s)).collect::<Result<_>>()?;
            binds.insert(a, (specs, keys));
        }
        for (name, specs) in custom {
            let Some(a) = Action::ALL.into_iter().find(|a| a.name() == name) else {
                let names: Vec<&str> = Action::ALL.iter().map(|a| a.name()).collect();
                bail!("unknown key action `{name}`; actions are {}", names.join(", "));
            };
            let keys = specs.iter().map(|s| Key::parse(s)).collect::<Result<_>>()?;
            binds.insert(a, (specs.clone(), keys));
        }
        Ok(Self { binds })
    }

    pub(crate) fn for_ecosystem(ecosystem: crate::ecosystem::Ecosystem, custom: &BTreeMap<String, Vec<String>>) -> Result<Self> {
        let mut profile = BTreeMap::new();
        if let Some(keys) = ecosystem.newline() {
            profile.insert(Action::Newline.name().into(), keys.iter().map(|key| (*key).into()).collect());
        }
        profile.extend(custom.clone());
        Self::new(&profile)
    }

    pub fn is(&self, a: Action, e: &KeyEvent) -> bool {
        self.binds.get(&a).is_some_and(|(_, keys)| keys.iter().any(|k| k.matches(e)))
    }

    /// The first key bound to `a`, for hints.
    pub fn label(&self, a: Action) -> String {
        self.binds.get(&a).and_then(|(s, _)| s.first().cloned()).unwrap_or_else(|| "unbound".into())
    }

    pub fn table(&self) -> String {
        let mut out = String::new();
        for (a, (specs, _)) in &self.binds {
            let keys = if specs.is_empty() { "(unbound)".to_string() } else { specs.join(", ") };
            out.push_str(&format!("{:<12} {:<28} {}\n", a.name(), keys, a.about()));
        }
        out.push_str("\nChange them in ~/.config/eviq/config.toml, e.g.\n[keys]\nsend_now = \"ctrl+s\"\nnewline = [\"shift+enter\", \"alt+enter\"]\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn parses_and_matches_specs() {
        let k = Key::parse("ctrl+s").unwrap();
        assert!(k.matches(&ev(KeyCode::Char('s'), KeyModifiers::CONTROL)));
        assert!(!k.matches(&ev(KeyCode::Char('s'), KeyModifiers::NONE)));
        assert!(Key::parse("shift+tab").unwrap().matches(&ev(KeyCode::BackTab, KeyModifiers::SHIFT)));
        assert!(Key::parse("F5").unwrap().matches(&ev(KeyCode::F(5), KeyModifiers::NONE)));
        assert!(Key::parse("hyper+x").is_err() && Key::parse("ctrl+").is_err() && Key::parse("bogus").is_err());
    }

    #[test]
    fn custom_bindings_replace_defaults_and_reject_typos() {
        let mut custom = BTreeMap::new();
        custom.insert("send_now".to_string(), vec!["alt+s".to_string()]);
        let km = KeyMap::new(&custom).unwrap();
        assert!(km.is(Action::SendNow, &ev(KeyCode::Char('s'), KeyModifiers::ALT)));
        assert!(!km.is(Action::SendNow, &ev(KeyCode::Char('s'), KeyModifiers::CONTROL)));
        assert!(km.is(Action::Panel, &ev(KeyCode::Char('b'), KeyModifiers::CONTROL)), "untouched actions keep defaults");
        custom.insert("sendnow".to_string(), vec!["x".to_string()]);
        assert!(KeyMap::new(&custom).is_err());
    }

    #[test]
    fn profile_newline_respects_explicit_user_keybindings() {
        use crate::ecosystem::Ecosystem;
        let explicit = BTreeMap::from([("newline".into(), vec!["ctrl+n".into()])]);
        assert_eq!(KeyMap::for_ecosystem(Ecosystem::ClaudeCode, &BTreeMap::new()).unwrap().label(Action::Newline), "alt+enter");
        assert_eq!(KeyMap::for_ecosystem(Ecosystem::Codex, &BTreeMap::new()).unwrap().label(Action::Newline), "ctrl+j");
        assert_eq!(KeyMap::for_ecosystem(Ecosystem::ClaudeCode, &explicit).unwrap().label(Action::Newline), "ctrl+n");
    }
}
