//! Pip, Eviq's pixel penguin. Each activity has a short loop drawn with half-block characters,
//! two pixels per cell, in grays only: a 12x8 sprite becomes 12 columns by 4 rows.

use std::fmt::Write as _;

pub const ROWS: usize = 4;

/// What Pip is doing, chosen from the tool that is running.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Cook,
    Coffee,
    Phone,
    Write,
    Inspect,
    Think,
}

const COOK: &[&str] = &[
    "Cooking",
    "Simmering",
    "Sautéing",
    "Flambéing",
    "Stir-frying",
    "Marinating",
    "Seasoning",
    "Whisking",
    "Kneading",
    "Baking",
    "Braising",
    "Caramelizing",
    "Searing",
    "Toasting",
    "Glazing",
    "Folding",
    "Reducing",
    "Plating",
    "Basting",
    "Poaching",
];
const COFFEE: &[&str] = &[
    "Brewing",
    "Percolating",
    "Sipping",
    "Steeping",
    "Recharging",
    "Mulling",
    "Decanting",
    "Infusing",
    "Frothing",
    "Grinding",
    "Pouring",
    "Savoring",
    "Warming up",
    "Refueling",
    "Dripping",
];
const THINK: &[&str] = &[
    "Pondering",
    "Musing",
    "Noodling",
    "Contemplating",
    "Daydreaming",
    "Ruminating",
    "Scheming",
    "Puzzling",
    "Philosophizing",
    "Conjuring",
    "Divining",
    "Hatching",
    "Untangling",
    "Tinkering",
    "Wrangling",
    "Distilling",
    "Weaving",
    "Sleuthing",
    "Whittling",
    "Calibrating",
    "Unraveling",
    "Spelunking",
    "Assembling",
    "Forging",
    "Sketching",
    "Polishing",
    "Waddling",
    "Huddling",
    "Sliding",
    "Fishing",
    "Pecking",
    "Preening",
    "Incubating",
    "Moonwalking",
    "Juggling",
    "Doodling",
    "Brainstorming",
    "Composing",
    "Orchestrating",
    "Deliberating",
    "Synthesizing",
    "Crystallizing",
    "Herding bits",
    "Reticulating",
    "Finagling",
    "Mustering",
    "Jiving",
    "Beboping",
    "Riffing",
    "Galvanizing",
];

/// A playful verb and pose for the wait on the model, picked from `seed`.
pub fn idle(seed: usize) -> (Act, &'static str) {
    let all = COOK.len() + COFFEE.len() + THINK.len();
    let i = seed % all;
    if i < COOK.len() {
        (Act::Cook, COOK[i])
    } else if i < COOK.len() + COFFEE.len() {
        (Act::Coffee, COFFEE[i - COOK.len()])
    } else {
        (Act::Think, THINK[i - COOK.len() - COFFEE.len()])
    }
}

/// The pose and verb for a running tool call.
pub fn for_tool(tool: &str, title: &str) -> (Act, &'static str) {
    let t = title.to_ascii_lowercase();
    match tool {
        "read" => (Act::Phone, "Reading"),
        "grep" | "find" => (Act::Phone, "Searching"),
        "outline" => (Act::Phone, "Mapping"),
        "fetch" => (Act::Phone, "Browsing"),
        "edit" => (Act::Write, "Editing"),
        "write" => (Act::Write, "Writing"),
        "diagnostics" => (Act::Inspect, "Diagnosing"),
        "task" => (Act::Think, "Delegating"),
        "jobs" => (Act::Coffee, "Watching"),
        "shell" if ["test", "pytest", "jest", "vitest", "spec"].iter().any(|w| t.contains(w)) => (Act::Inspect, "Testing"),
        "shell" if ["build", "check", "clippy", "tsc", "lint", "make", "compile"].iter().any(|w| t.contains(w)) => {
            (Act::Inspect, "Building")
        }
        "shell" => (Act::Cook, "Running"),
        _ if tool.contains("__") => (Act::Phone, "Calling"),
        _ => (Act::Think, "Working"),
    }
}

const BODY: [&str; 8] = ["...K....", "..KKKK..", ".KWKKWK.", ".KKLLKK.", "KKWWWWKK", ".KWWWWK.", ".KWWWWK.", ".LL..LL."];
const BLINK: &str = ".KKKKKK.";

/// The 4-pixel-wide prop beside Pip, per activity and frame.
fn prop(act: Act, f: usize) -> [&'static str; 8] {
    const E: &str = "....";
    match act {
        Act::Cook => [
            [E, E, E, ".W..", "LLLL", E, E, E],
            [E, "..W.", E, "...L", "LLL.", E, E, E],
            ["..W.", E, E, E, "LLLL", E, E, E],
            [E, E, ".W..", E, "LLLL", E, E, E],
        ][f % 4],
        Act::Coffee => {
            [[E, "..W.", ".W..", "..W.", "LLL.", "LLLL", "LLL.", E], [E, ".W..", "..W.", ".W..", "LLL.", "LLLL", "LLL.", E]][f / 2 % 2]
        }
        Act::Phone => [[E, E, E, "KK..", "KW..", "KK..", E, E], [E, E, E, "KK..", "KL..", "KK..", E, E]][f / 3 % 2],
        Act::Write => [
            [E, E, E, "..L.", ".L..", "L...", "WWWW", "WWWW"],
            [E, E, E, "...L", "..L.", ".L..", "KWWW", "WWWW"],
            [E, E, "...L", "..L.", ".L..", E, "KKWW", "WWWW"],
            [E, E, E, "...L", "..L.", "..L.", "KKKW", "WWWW"],
        ][f % 4],
        Act::Inspect => [[E, ".LL.", "LW.L", ".LL.", "L...", E, E, E], [E, E, ".LL.", "L.WL", ".LL.", "L...", E, E]][f / 2 % 2],
        Act::Think => [
            [E, E, E, "W...", E, E, E, E],
            [E, E, ".W..", "W...", E, E, E, E],
            [E, "..WW", ".W..", "W...", E, E, E, E],
            [E, E, E, E, E, E, E, E],
        ][f / 2 % 4],
    }
}

fn gray(c: u8) -> Option<u8> {
    match c {
        b'K' => Some(240),
        b'L' => Some(250),
        b'W' => Some(255),
        _ => None,
    }
}

/// Pip standing still, for the banner.
pub fn still() -> [String; ROWS] {
    frame(Act::Think, 6)
}

/// Pip doing `act` at animation step `tick`, as `ROWS` lines of ANSI-colored text.
pub fn frame(act: Act, tick: usize) -> [String; ROWS] {
    let p = prop(act, tick);
    let blink = tick % 32 < 2;
    let rows: Vec<Vec<u8>> = (0..8).map(|r| [if r == 2 && blink { BLINK } else { BODY[r] }, p[r]].concat().into_bytes()).collect();
    std::array::from_fn(|i| {
        let (top, bottom) = (&rows[2 * i], &rows[2 * i + 1]);
        let mut s = String::new();
        for x in 0..top.len() {
            match (gray(top[x]), gray(bottom[x])) {
                (None, None) => s.push(' '),
                (Some(t), None) => _ = write!(s, "\x1b[38;5;{t}m▀\x1b[0m"),
                (None, Some(b)) => _ = write!(s, "\x1b[38;5;{b}m▄\x1b[0m"),
                (Some(t), Some(b)) if t == b => _ = write!(s, "\x1b[38;5;{t}m█\x1b[0m"),
                (Some(t), Some(b)) => _ = write!(s, "\x1b[38;5;{t};48;5;{b}m▀\x1b[0m"),
            }
        }
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_is_twelve_cells_wide() {
        let ansi = regex::Regex::new("\x1b\\[[0-9;]*m").unwrap();
        for act in [Act::Cook, Act::Coffee, Act::Phone, Act::Write, Act::Inspect, Act::Think] {
            for t in 0..64 {
                for row in frame(act, t) {
                    let plain = ansi.replace_all(&row, "").chars().count();
                    assert_eq!(plain, 12, "{act:?} frame {t}");
                }
            }
        }
    }

    #[test]
    fn tools_pick_matching_poses() {
        assert_eq!(for_tool("shell", "cargo test -q").1, "Testing");
        assert_eq!(for_tool("edit", "src/a.rs").0, Act::Write);
        assert!(COOK.len() + COFFEE.len() + THINK.len() >= 80);
    }
}
