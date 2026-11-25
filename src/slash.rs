//! Prompt-line completion: typing `/` shows the best command inline, `@` the best workspace file;
//! Tab lists every match ranked by how well it matches what was typed.

use std::borrow::Cow;

use rustyline::completion::{Completer, Pair};
use rustyline::highlight::{CmdKind, Highlighter};
use rustyline::hint::{Hint, Hinter};
use rustyline::validate::Validator;
use rustyline::{Context, Helper};

pub struct Slash {
    commands: Vec<(String, String)>,
    /// Workspace paths offered after `@`, refreshed before each prompt.
    pub files: Vec<String>,
}

impl Slash {
    /// Commands are taken from help text lines of the form `/name args   description`.
    pub fn new(help: &str) -> Self {
        let mut commands: Vec<(String, String)> = help
            .lines()
            .filter(|l| l.starts_with('/'))
            .map(|l| {
                let name = l.split_whitespace().next().unwrap_or("").to_string();
                let desc = l.split_once("  ").map_or("", |(_, d)| d.trim()).to_string();
                (name, desc)
            })
            .collect();
        commands.push(("/help".into(), "list commands".into()));
        Self { commands, files: Vec::new() }
    }

    /// Commands matching `typed` (which starts with `/`), best first.
    pub fn rank(&self, typed: &str) -> Vec<&(String, String)> {
        let q = typed.trim_start_matches('/').to_ascii_lowercase();
        let mut hits: Vec<(usize, &(String, String))> = self.commands.iter().filter_map(|c| score(&q, &c.0[1..]).map(|s| (s, c))).collect();
        hits.sort_by_key(|&(s, c)| (s, c.0.len()));
        hits.into_iter().map(|(_, c)| c).collect()
    }

    /// Files matching `typed` (after `@`), best first: by file name, then by whole path.
    pub fn rank_files(&self, typed: &str) -> Vec<&String> {
        let q = typed.to_ascii_lowercase();
        let mut hits: Vec<(usize, &String)> = self
            .files
            .iter()
            .filter_map(|f| {
                let lower = f.to_ascii_lowercase();
                let name = lower.rsplit('/').next().unwrap_or(&lower);
                score(&q, name).or_else(|| score(&q, &lower).map(|s| s + 5)).map(|s| (s, f))
            })
            .collect();
        hits.sort_by_key(|&(s, f)| (s, f.len()));
        hits.into_iter().take(40).map(|(_, f)| f).collect()
    }

    fn word(line: &str, pos: usize) -> Option<&str> {
        let w = &line[..pos];
        (w.starts_with('/') && !w.contains(char::is_whitespace)).then_some(w)
    }

    /// The `@path` being typed at `pos`: its start offset and the text after `@`.
    fn mention(line: &str, pos: usize) -> Option<(usize, &str)> {
        let start = line[..pos].rfind(char::is_whitespace).map_or(0, |i| i + 1);
        line[start..pos].strip_prefix('@').map(|q| (start, q))
    }
}

/// Lower is better: prefix, then substring, then in-order letters, then one typo.
fn score(q: &str, name: &str) -> Option<usize> {
    if name.starts_with(q) {
        return Some(0);
    }
    if let Some(i) = name.find(q) {
        return Some(10 + i);
    }
    let mut rest = name.chars();
    if q.chars().all(|c| rest.any(|n| n == c)) {
        return Some(20 + name.len() - q.len());
    }
    let near = q.len() >= 2 && name.get(..q.len()).is_some_and(|p| p.chars().zip(q.chars()).filter(|(a, b)| a != b).count() <= 1);
    near.then_some(40)
}

pub struct CommandHint {
    display: String,
    completion: String,
}

impl Hint for CommandHint {
    fn display(&self) -> &str {
        &self.display
    }

    fn completion(&self) -> Option<&str> {
        Some(&self.completion)
    }
}

impl Completer for Slash {
    type Candidate = Pair;

    fn complete(&self, line: &str, pos: usize, _: &Context<'_>) -> rustyline::Result<(usize, Vec<Pair>)> {
        if let Some((start, q)) = Self::mention(line, pos) {
            let pairs = self.rank_files(q).into_iter().map(|f| Pair { display: f.clone(), replacement: format!("@{f} ") }).collect();
            return Ok((start, pairs));
        }
        let Some(w) = Self::word(line, pos) else { return Ok((pos, Vec::new())) };
        let pairs = self
            .rank(w)
            .into_iter()
            .map(|(name, desc)| Pair { display: format!("{name:<10} {desc}"), replacement: format!("{name} ") })
            .collect();
        Ok((0, pairs))
    }
}

impl Hinter for Slash {
    type Hint = CommandHint;

    fn hint(&self, line: &str, pos: usize, _: &Context<'_>) -> Option<CommandHint> {
        if pos != line.len() {
            return None;
        }
        if let Some((_, q)) = Self::mention(line, pos) {
            let best = self.rank_files(q).into_iter().next()?;
            return Some(match best.strip_prefix(q) {
                Some(rest) => CommandHint { display: rest.to_string(), completion: rest.to_string() },
                None => CommandHint { display: format!("  → @{best}  (tab)"), completion: String::new() },
            });
        }
        let w = Self::word(line, pos).filter(|_| pos == line.len())?;
        let (name, desc) = self.rank(w).into_iter().next()?;
        let completion = name.strip_prefix(w).unwrap_or("").to_string();
        let display = if completion.is_empty() && name != w { format!("  → {name}  {desc}") } else { format!("{completion}  {desc}") };
        Some(CommandHint { display, completion })
    }
}

impl Highlighter for Slash {
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(crate::ui::dim(hint))
    }

    fn highlight_char(&self, _: &str, _: usize, _: CmdKind) -> bool {
        false
    }
}

impl Validator for Slash {}
impl Helper for Slash {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_prefix_then_fuzzy_then_typos() {
        let s = Slash::new(crate::repl::HELP);
        let names = |q: &str| s.rank(q).iter().map(|c| c.0.clone()).collect::<Vec<_>>();
        assert_eq!(names("/un")[0], "/undo");
        assert_eq!(names("/r")[..3], ["/redo", "/race", "/rewind"]);
        assert_eq!(names("/cntx")[0], "/context");
        assert_eq!(names("/ubdo")[0], "/undo");
        assert!(names("/zzz").is_empty());
        assert_eq!(names("/").len(), s.commands.len());
    }

    #[test]
    fn ranks_files_by_name_then_path() {
        let mut s = Slash::new(crate::repl::HELP);
        s.files = ["src/agent.rs", "src/tools/shell.rs", "docs/agents.md", "README.md"].map(String::from).to_vec();
        assert_eq!(s.rank_files("shel")[0], "src/tools/shell.rs");
        assert_eq!(s.rank_files("agent")[..2], ["src/agent.rs", "docs/agents.md"]);
        assert_eq!(s.rank_files("tools/")[0], "src/tools/shell.rs");
        assert_eq!(Slash::mention("fix @src/ag", 11), Some((4, "src/ag")));
        assert_eq!(Slash::mention("email a@b", 9), None);
    }
}
