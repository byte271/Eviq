use clap::ValueEnum;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum Ecosystem {
    #[default]
    Eviq,
    ClaudeCode,
    Codex,
    Cursor,
    OpenCode,
    GeminiCli,
}

impl Ecosystem {
    fn instruction_paths(self) -> &'static [&'static str] {
        match self {
            Self::Eviq => &["EVIQ.md", "AGENTS.md", "CLAUDE.md"],
            Self::ClaudeCode => &["EVIQ.md", "CLAUDE.md", ".claude/CLAUDE.md"],
            Self::Codex => &["EVIQ.md", "AGENTS.override.md", "AGENTS.md", ".codex/AGENTS.md"],
            Self::Cursor => &["EVIQ.md", ".cursorrules", "AGENTS.md"],
            Self::OpenCode => &["EVIQ.md", "AGENTS.md", "CLAUDE.md"],
            Self::GeminiCli => &["EVIQ.md", "GEMINI.md"],
        }
    }

    pub(crate) fn instructions(self, root: &Path) -> Vec<(String, String)> {
        if crate::transfer::lacks_workspace_trust(root) {
            return Vec::new();
        }
        self.instructions_with_trust(root, crate::trust::is_trusted(root))
    }

    fn instructions_with_trust(self, root: &Path, trusted: bool) -> Vec<(String, String)> {
        let read = |path: &Path| {
            let file = crate::tools::open_read_path(path).ok()?;
            String::from_utf8(crate::tools::read_open_file(&file, 64 * 1024).ok()?).ok()
        };
        let paths = self.instruction_paths();
        let eligible = if trusted || self == Self::Eviq { paths } else { &paths[..1] };
        let base = eligible.iter().find_map(|name| read(&root.join(name)).map(|text| ((*name).into(), text)));
        let mut found = Vec::from_iter(base);
        if self == Self::Cursor && trusted {
            let mut rules = std::fs::read_dir(root.join(".cursor/rules"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "mdc"))
                .collect::<Vec<_>>();
            rules.sort();
            found.extend(rules.into_iter().take(16).filter_map(|path| {
                let text = read(&path)?;
                let mut lines = text.lines();
                if lines.next()? != "---" {
                    return None;
                }
                let mut always = false;
                while let Some(line) = lines.next() {
                    if line == "---" {
                        let name = path.strip_prefix(root).ok()?.to_string_lossy().into_owned();
                        return always.then(|| (name, lines.collect::<Vec<_>>().join("\n")));
                    }
                    always |= line.trim() == "alwaysApply: true";
                }
                None
            }));
        }
        found
    }

    pub(crate) fn command(self, name: &str) -> &str {
        match (self, name) {
            (Self::Codex, "approvals") | (Self::ClaudeCode, "permissions") => "mode",
            _ => name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn profiles_select_only_their_preferred_root_instructions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for file in ["AGENTS.md", "CLAUDE.md", ".cursorrules", "GEMINI.md", "AGENTS.override.md"] {
            fs::write(root.join(file), file).unwrap();
        }
        for (profile, expected) in [
            (Ecosystem::Eviq, "AGENTS.md"),
            (Ecosystem::ClaudeCode, "CLAUDE.md"),
            (Ecosystem::Codex, "AGENTS.override.md"),
            (Ecosystem::Cursor, ".cursorrules"),
            (Ecosystem::OpenCode, "AGENTS.md"),
            (Ecosystem::GeminiCli, "GEMINI.md"),
        ] {
            assert_eq!(profile.instructions_with_trust(&root, true), vec![(expected.into(), expected.into())]);
            if profile != Ecosystem::Eviq {
                assert!(profile.instructions_with_trust(&root, false).is_empty());
            }
        }
    }

    #[test]
    fn cursor_loads_only_unconditional_rules_and_strips_frontmatter() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let rules = root.join(".cursor/rules");
        fs::create_dir_all(&rules).unwrap();
        fs::write(rules.join("a.mdc"), "---\nalwaysApply: false\nglobs: '*.css'\n---\nNot loaded").unwrap();
        fs::write(rules.join("b.mdc"), "---\nalwaysApply: true\n---\nAlways loaded").unwrap();
        fs::write(rules.join("c.mdc"), "---\nalwaysApply: true\nNo closing fence").unwrap();
        let selected = Ecosystem::Cursor.instructions_with_trust(&root, true);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].1, "Always loaded");
        assert!(Ecosystem::Cursor.instructions_with_trust(&root, false).is_empty());
    }

    #[test]
    fn approval_aliases_are_profile_specific() {
        assert_eq!(Ecosystem::Codex.command("approvals"), "mode");
        assert_eq!(Ecosystem::ClaudeCode.command("permissions"), "mode");
        for profile in [Ecosystem::Eviq, Ecosystem::Cursor, Ecosystem::OpenCode, Ecosystem::GeminiCli] {
            assert_eq!(profile.command("approvals"), "approvals");
            assert_eq!(profile.command("permissions"), "permissions");
        }
    }
}
