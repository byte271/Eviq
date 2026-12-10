//! Pip, Eviq's penguin: a 12×12 pixel sprite drawn with half blocks, two pixels per character
//! cell. Pip blinks and sometimes waves while Eviq waits for you, and waddles while it works.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

/// Pixels: `.` empty, `K` body, `W` white, `O` beak and feet, `E` eye, `B` blush.
/// A black cap, two separated eyes and a short beak, then a round belly. The old
/// sprite started the white face at the crown and left holes in the flippers.
const BASE: [&str; 12] = [
    "....KKKK....",
    "...KKKKKK...",
    "..KKKKKKKK..",
    "..KWEWWWEK..",
    "..KBWOOWBK..",
    "..KKWWWWKK..",
    ".KKWWWWWWKK.",
    "KKKWWWWWWKKK",
    ".KKWWWWWWKK.",
    "..KKWWWWKK..",
    "...KKKKKK...",
    "...OO..OO...",
];

pub const WIDTH: usize = 12;
pub const HEIGHT: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pose {
    Idle,
    Blink,
    Wave,
    StepLeft,
    StepRight,
}

/// The pose for a moment: `tick` counts tenths of a second.
pub fn pose(tick: u64, busy: bool) -> Pose {
    if busy {
        return if (tick / 3).is_multiple_of(2) { Pose::StepLeft } else { Pose::StepRight };
    }
    match tick % 80 {
        47 | 48 => Pose::Blink,
        60..=67 => Pose::Wave,
        _ => Pose::Idle,
    }
}

fn pixels(pose: Pose) -> [Vec<u8>; 12] {
    let mut rows = BASE.map(|r| r.as_bytes().to_vec());
    match pose {
        Pose::Idle => {}
        Pose::Blink => {
            rows[3] = b"..KWWWWWWK..".to_vec();
        }
        Pose::Wave => {
            // Lift the right flipper beside the cheek and tuck its lower edge.
            rows[4] = b"..KBWOOWBK.K".to_vec();
            rows[5] = b"..KKWWWWKKKK".to_vec();
            rows[7] = b"KKKWWWWWWK..".to_vec();
        }
        Pose::StepLeft => rows[11] = b"..OO...OO...".to_vec(),
        Pose::StepRight => rows[11] = b"...OO...OO..".to_vec(),
    }
    rows
}

fn color(p: u8) -> Option<Color> {
    Some(match p {
        // Charcoal stays visible on a black terminal without turning the body purple.
        b'K' => Color::Indexed(238),
        b'W' => Color::Indexed(231),
        b'O' => Color::Indexed(208),
        b'E' => Color::Indexed(16),
        b'B' => Color::Indexed(218),
        _ => return None,
    })
}

/// Pip as `HEIGHT` lines of `WIDTH` cells. Each cell shows its upper pixel in the foreground of
/// `▀` and its lower pixel in the background, so the sprite keeps square pixels.
pub fn lines(pose: Pose) -> Vec<Line<'static>> {
    let px = pixels(pose);
    (0..HEIGHT)
        .map(|r| {
            let spans: Vec<Span<'static>> = (0..WIDTH)
                .map(|c| match (color(px[2 * r][c]), color(px[2 * r + 1][c])) {
                    (None, None) => Span::raw(" "),
                    (Some(top), None) => Span::styled("▀", Style::new().fg(top)),
                    (None, Some(bottom)) => Span::styled("▄", Style::new().fg(bottom)),
                    (Some(top), Some(bottom)) if top == bottom => Span::styled("█", Style::new().fg(top)),
                    (Some(top), Some(bottom)) => Span::styled("▀", Style::new().fg(top).bg(bottom)),
                })
                .collect();
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pose_is_a_full_grid() {
        for pose in [Pose::Idle, Pose::Blink, Pose::Wave, Pose::StepLeft, Pose::StepRight] {
            assert!(pixels(pose).iter().all(|r| r.len() == WIDTH), "{pose:?}");
            let art = lines(pose);
            assert_eq!(art.len(), HEIGHT);
            assert!(art.iter().all(|l| l.spans.len() == WIDTH));
        }
        assert_eq!(pose(47, false), Pose::Blink);
        assert_ne!(pose(0, true), pose(3, true), "Pip waddles while Eviq works");
    }
}
