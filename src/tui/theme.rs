//! Colors and glyphs. Colors have semantic names; 256-color terminals get a soft palette, 16-color
//! terminals the nearest named colors, and `NO_COLOR` none at all. No background colors are used,
//! so the interface reads the same on light and dark themes.

use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    /// Brand color: the prompt, headings, focus.
    pub accent: Color,
    /// Tools that only read.
    pub read: Color,
    /// Tools that change files.
    pub write: Color,
    /// Tools that run commands or reach out.
    pub exec: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    pub code: Color,
}

impl Palette {
    fn rich() -> Self {
        Self {
            text: Color::Reset,
            muted: Color::Indexed(246),
            faint: Color::Indexed(240),
            accent: Color::Indexed(179),
            read: Color::Indexed(110),
            write: Color::Indexed(150),
            exec: Color::Indexed(176),
            ok: Color::Indexed(114),
            warn: Color::Indexed(215),
            err: Color::Indexed(203),
            code: Color::Indexed(152),
        }
    }

    fn basic() -> Self {
        Self {
            text: Color::Reset,
            muted: Color::Gray,
            faint: Color::DarkGray,
            accent: Color::Yellow,
            read: Color::Blue,
            write: Color::Green,
            exec: Color::Magenta,
            ok: Color::Green,
            warn: Color::Yellow,
            err: Color::Red,
            code: Color::Cyan,
        }
    }

    pub fn plain() -> Self {
        let r = Color::Reset;
        Self { text: r, muted: r, faint: r, accent: r, read: r, write: r, exec: r, ok: r, warn: r, err: r, code: r }
    }

    pub fn fg(&self, c: Color) -> Style {
        Style::new().fg(c)
    }

    pub fn muted(&self) -> Style {
        self.fg(self.muted)
    }

    pub fn faint(&self) -> Style {
        self.fg(self.faint)
    }

    pub fn bold(&self, c: Color) -> Style {
        self.fg(c).add_modifier(Modifier::BOLD)
    }
}

pub fn palette() -> &'static Palette {
    static P: OnceLock<Palette> = OnceLock::new();
    P.get_or_init(|| {
        if std::env::var_os("NO_COLOR").is_some() {
            return Palette::plain();
        }
        let term = std::env::var("TERM").unwrap_or_default();
        let truecolor = std::env::var("COLORTERM").is_ok_and(|c| c.contains("truecolor") || c.contains("24bit"));
        if truecolor || term.contains("256") || term.contains("kitty") || term.contains("alacritty") || term.contains("wezterm") {
            Palette::rich()
        } else {
            Palette::basic()
        }
    })
}

pub const PROMPT: &str = "❯";
pub const OPEN: &str = "▾";
pub const CLOSED: &str = "▸";
pub const BULLET: &str = "•";
pub const GUTTER: &str = "│";
pub const OK: &str = "✓";
pub const ERR: &str = "✗";
pub const WARN: &str = "!";
pub const INFO: &str = "·";
pub const THINK: &str = "✻";
pub const STEER: &str = "↳";
pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
