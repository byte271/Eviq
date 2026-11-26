//! Motion: how the busy line, the level meter and Pip move at each thinking level, so a deeper
//! level feels different at a glance. Everything is a pure function of the clock.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use super::theme::{Palette, SPINNER};
use crate::provider::Effort;

pub struct Feel {
    pub frames: &'static [&'static str],
    /// Milliseconds per frame.
    pub speed: u64,
    pub color: Color,
    pub glow: Color,
    pub verb: &'static str,
    pub about: &'static str,
}

const RAINBOW: [u8; 10] = [203, 209, 215, 221, 155, 85, 81, 75, 141, 177];

pub fn feel(e: Effort) -> Feel {
    match e {
        Effort::Low => Feel {
            frames: &["·", "∙", "•", "∙"],
            speed: 90,
            color: Color::Indexed(110),
            glow: Color::Indexed(153),
            verb: "Working",
            about: "quick: thinks briefly and answers fast",
        },
        Effort::Medium => Feel {
            frames: &SPINNER,
            speed: 80,
            color: Color::Indexed(179),
            glow: Color::Indexed(223),
            verb: "Thinking",
            about: "balanced: thinks when it helps",
        },
        Effort::High => Feel {
            frames: &["✶", "✷", "✸", "✹", "✺", "✹", "✸", "✷"],
            speed: 90,
            color: Color::Indexed(176),
            glow: Color::Indexed(219),
            verb: "Thinking",
            about: "deep: thinks problems through",
        },
        Effort::Xhigh => Feel {
            frames: &["◜", "◠", "◝", "◞", "◡", "◟"],
            speed: 80,
            color: Color::Indexed(211),
            glow: Color::Indexed(224),
            verb: "Thinking hard",
            about: "deeper: more reasoning, slower replies",
        },
        Effort::Max => Feel {
            frames: &["✦", "✧", "✶", "✷", "✸", "✹", "✺", "✹", "✸", "✷", "✶", "✧"],
            speed: 70,
            color: Color::Indexed(213),
            glow: Color::Indexed(231),
            verb: "Thinking deeply",
            about: "maximum: thinks as long as it needs; slowest, most tokens",
        },
    }
}

fn plain(p: &Palette) -> bool {
    p.accent == Color::Reset
}

pub fn spinner(e: Effort, ms: u64, p: &Palette) -> Span<'static> {
    let f = feel(e);
    let frame = f.frames[(ms / f.speed) as usize % f.frames.len()];
    let color = if plain(p) {
        Color::Reset
    } else if e == Effort::Max {
        Color::Indexed(RAINBOW[(ms / 120) as usize % RAINBOW.len()])
    } else {
        f.color
    };
    Span::styled(frame, Style::new().fg(color).add_modifier(Modifier::BOLD))
}

/// `text` with light moving across it: none at low, a soft band at medium, a bright band at high,
/// two bands at xhigh, a running rainbow at max.
pub fn shimmer(text: &str, ms: u64, e: Effort, p: &Palette) -> Vec<Span<'static>> {
    let f = feel(e);
    if plain(p) || e == Effort::Low {
        return vec![Span::styled(text.to_string(), Style::new().add_modifier(Modifier::BOLD))];
    }
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len().max(1) as i64;
    let span = n + 8;
    let head = ((ms / 60) as i64) % span - 4;
    let mut out = Vec::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        let i = i as i64;
        let style = match e {
            Effort::Max => {
                let k = (i + (ms / 70) as i64).rem_euclid(RAINBOW.len() as i64) as usize;
                Style::new().fg(Color::Indexed(RAINBOW[k])).add_modifier(Modifier::BOLD)
            }
            _ => {
                let near = (i - head).abs() <= 1 || (e == Effort::Xhigh && (i - (head - span / 2).rem_euclid(span)).abs() <= 1);
                let base = Style::new().fg(f.color).add_modifier(Modifier::BOLD);
                if near { base.fg(f.glow) } else { base }
            }
        };
        out.push(Span::styled(c.to_string(), style));
    }
    out
}

/// `▰▰▰▱▱ high`. While a change is animating (`progress` < 1) the cells light up one by one with
/// a spark at the front.
pub fn meter(e: Effort, progress: Option<f32>, p: &Palette) -> Vec<Span<'static>> {
    let f = feel(e);
    let level = Effort::ALL.iter().position(|x| *x == e).unwrap_or(0) + 1;
    let lit = match progress {
        Some(t) if t < 1.0 => ((t * level as f32).ceil() as usize).clamp(1, level),
        _ => level,
    };
    let animating = progress.is_some_and(|t| t < 1.0);
    let mut out = Vec::new();
    for k in 1..=Effort::ALL.len() {
        let (glyph, style) = if k <= lit {
            let color = if e == Effort::Max && !plain(p) { Color::Indexed(RAINBOW[(k * 2) % RAINBOW.len()]) } else { f.color };
            let glyph = if animating && k == lit { "✦" } else { "▰" };
            (glyph, Style::new().fg(if animating && k == lit { f.glow } else { color }))
        } else {
            ("▱", p.faint())
        };
        out.push(Span::styled(glyph, style));
    }
    out.push(Span::styled(format!(" {}", e.name()), Style::new().fg(f.color)));
    out
}

/// The sparkles over Pip on the welcome screen: more of them, and livelier, at deeper levels.
pub fn aura(e: Effort, ms: u64, p: &Palette) -> Vec<Span<'static>> {
    let pattern: &[&str] = match e {
        Effort::Low => &[],
        Effort::Medium => &["·"],
        Effort::High => &["✧", " ", "·"],
        Effort::Xhigh => &["✦", " ", "✧", " ", "·"],
        Effort::Max => &["✧", " ", "✦", " ", "✧", " ", "✦", " ", "✧"],
    };
    let f = feel(e);
    let mut out = Vec::new();
    for (i, g) in pattern.iter().enumerate() {
        let twinkle = ((ms / 250) as usize + i).is_multiple_of(4);
        let color = if plain(p) {
            Color::Reset
        } else if e == Effort::Max {
            Color::Indexed(RAINBOW[(i + (ms / 150) as usize) % RAINBOW.len()])
        } else if twinkle {
            f.glow
        } else {
            f.color
        };
        out.push(Span::styled(*g, Style::new().fg(color)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_level_has_its_own_feel() {
        let p = Palette::plain();
        let mut seen = std::collections::HashSet::new();
        for e in Effort::ALL {
            let f = feel(e);
            assert!(!f.frames.is_empty() && f.speed > 0);
            assert!(seen.insert(f.frames.join("")), "{e:?} reuses another level's frames");
            let m = meter(e, None, &p);
            let filled = m.iter().filter(|s| s.content == "▰").count();
            assert_eq!(filled, Effort::ALL.iter().position(|x| *x == e).unwrap() + 1);
        }
        let shown: String = shimmer("Thinking", 500, Effort::Max, &Palette::plain()).iter().map(|s| s.content.to_string()).collect();
        assert_eq!(shown, "Thinking");
        let half = meter(Effort::Max, Some(0.5), &p);
        assert!(half.iter().any(|s| s.content == "✦"), "a change animates with a spark");
    }
}
