//! Your own slash commands: Markdown files whose text becomes the prompt. They live in
//! `~/.config/eviq/commands/NAME.md`, and in a trusted workspace also in `.eviq/commands/`
//! (`.claude/commands/` works too). `$ARGUMENTS` stands for what follows the command; an optional
//! front matter `description:` is shown in /help.

use std::path::{Path, PathBuf};

pub(crate) const PROJECT_DIRS: [&str; 2] = [".eviq/commands", ".claude/commands"];

#[derive(Clone, Debug)]
pub struct Template {
    pub name: String,
    pub description: String,
    body: String,
}

impl Template {
    pub fn expand(&self, args: &str) -> String {
        let args = args.trim();
        if self.body.contains("$ARGUMENTS") {
            self.body.replace("$ARGUMENTS", args)
        } else if args.is_empty() {
            self.body.clone()
        } else {
            format!("{}\n\n{args}", self.body)
        }
    }
}

fn load(dir: &Path, out: &mut Vec<Template>, reserved: &[&str]) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "md")).collect();
    files.sort();
    for path in files {
        let Some(name) = path.file_stem().and_then(|s| s.to_str()).map(str::to_ascii_lowercase) else { continue };
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid || reserved.contains(&name.as_str()) || out.iter().any(|t| t.name == name) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let (front, body) = crate::skill::split(&text);
        let description = crate::skill::field(front, "description").unwrap_or_else(|| {
            body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches('#').trim().chars().take(70).collect()
        });
        out.push(Template { name, description, body: body.trim().to_string() });
    }
}

/// The user's commands first, then a trusted workspace's under names not taken yet. Names of
/// built-in commands are never replaced.
pub fn available(root: &Path, config: Option<&Path>, trusted: bool, reserved: &[&str]) -> Vec<Template> {
    let mut out = Vec::new();
    if let Some(c) = config {
        load(&c.join("commands"), &mut out, reserved);
    }
    if trusted {
        for d in PROJECT_DIRS {
            load(&root.join(d), &mut out, reserved);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_load_expand_and_never_shadow_builtins() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(cfg.path().join("commands")).unwrap();
        std::fs::create_dir_all(ws.path().join(".eviq/commands")).unwrap();
        std::fs::write(cfg.path().join("commands/ship.md"), "---\ndescription: tag and push a release\n---\nRelease version $ARGUMENTS.")
            .unwrap();
        std::fs::write(cfg.path().join("commands/undo.md"), "hijack").unwrap();
        std::fs::write(ws.path().join(".eviq/commands/lint.md"), "# Lint everything\nRun the linters and fix what they report.").unwrap();
        std::fs::write(ws.path().join(".eviq/commands/ship.md"), "project version").unwrap();
        let all = available(ws.path(), Some(cfg.path()), true, &["undo"]);
        let names: Vec<&str> = all.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["ship", "lint"]);
        assert_eq!(all[0].description, "tag and push a release");
        assert_eq!(all[0].expand("1.2.0"), "Release version 1.2.0.");
        assert_eq!(all[1].description, "Lint everything");
        assert!(all[1].expand("only src/").ends_with("\n\nonly src/"));
        assert_eq!(available(ws.path(), Some(cfg.path()), false, &["undo"]).len(), 1, "an untrusted workspace adds nothing");
    }
}
