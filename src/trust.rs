//! Workspaces the user trusts to extend Eviq. Project skills, roles and commands are instructions for the
//! model, so a cloned repository could use them to steer it; they load only from workspaces listed
//! in `trust.toml` in the user's config directory. Project instruction files (`AGENTS.md` and
//! friends) are read everywhere, as in other agents.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct Trusted {
    #[serde(default)]
    workspaces: Vec<PathBuf>,
}

fn file() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("trust.toml"))
}

fn load() -> Trusted {
    file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
}

fn save(t: &Trusted) -> Result<()> {
    let path = file().context("no config directory")?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    crate::snapshot::durable_write(&path, toml::to_string(t)?.as_bytes(), Some(0o600))
}

pub fn list() -> Vec<PathBuf> {
    load().workspaces
}

pub fn is_trusted(root: &Path) -> bool {
    load().workspaces.iter().any(|w| w == root)
}

/// Returns false when `root` was already trusted.
pub fn add(root: &Path) -> Result<bool> {
    let mut t = load();
    if t.workspaces.iter().any(|w| w == root) {
        return Ok(false);
    }
    t.workspaces.push(root.to_path_buf());
    save(&t).map(|()| true)
}

/// Returns false when `root` was not trusted.
pub fn remove(root: &Path) -> Result<bool> {
    let mut t = load();
    let before = t.workspaces.len();
    t.workspaces.retain(|w| w != root);
    if t.workspaces.len() == before {
        return Ok(false);
    }
    save(&t).map(|()| true)
}

/// The project directories in `root` that hold skills, roles or commands, which load only with trust.
pub fn extensions(root: &Path) -> Vec<&'static str> {
    let has = |dir: &Path, f: &dyn Fn(&Path) -> bool| std::fs::read_dir(dir).is_ok_and(|mut e| e.any(|e| e.is_ok_and(|e| f(&e.path()))));
    let mut out: Vec<&'static str> =
        crate::skill::PROJECT_DIRS.iter().copied().filter(|d| has(&root.join(d), &|p| p.join("SKILL.md").is_file())).collect();
    if has(&root.join(crate::role::PROJECT_DIR), &|p| p.extension().is_some_and(|x| x == "md")) {
        out.push(crate::role::PROJECT_DIR);
    }
    out.extend(
        crate::template::PROJECT_DIRS
            .into_iter()
            .filter(|d| has(&root.join(d), &|p| p.extension().is_some_and(|x| x == "md") && p.is_file())),
    );
    out
}

/// Whether to load `root`'s project extensions. Asks once on a terminal when the workspace
/// has some and is not trusted yet; elsewhere it says how to trust it.
pub fn decide(root: &Path, interactive: bool) -> bool {
    let found = extensions(root);
    if found.is_empty() || is_trusted(root) {
        return true;
    }
    let what = found.join(", ");
    if interactive && std::io::stdin().is_terminal() {
        eprint!(
            "This workspace provides project extensions ({what}): instructions the model would follow.\nTrust {} and load them? [y/N] ",
            root.display()
        );
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        if matches!(line.trim(), "y" | "Y" | "yes") {
            return match add(root) {
                Ok(_) => true,
                Err(e) => {
                    eprintln!("could not save trust: {e:#}");
                    true
                }
            };
        }
    }
    eprintln!("note: project extensions in {what} were not loaded; `eviq trust add` loads them in this workspace");
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_with_only_commands_still_needs_trust() {
        for project_dir in crate::template::PROJECT_DIRS {
            let dir = tempfile::tempdir().unwrap();
            let commands = dir.path().join(project_dir);
            std::fs::create_dir_all(&commands).unwrap();
            std::fs::write(commands.join("fixture.md"), "Explain the selected file.").unwrap();
            assert_eq!(extensions(dir.path()), [project_dir]);
            let trusted = decide(dir.path(), false);
            assert!(!trusted);
            assert!(crate::template::available(dir.path(), None, trusted, &[]).is_empty());
        }
    }

    #[test]
    fn finds_project_extensions() {
        let dir = tempfile::tempdir().unwrap();
        assert!(extensions(dir.path()).is_empty());
        std::fs::create_dir_all(dir.path().join(".claude/skills/deploy")).unwrap();
        std::fs::write(dir.path().join(".claude/skills/deploy/SKILL.md"), "---\nname: deploy\n---\n").unwrap();
        std::fs::create_dir_all(dir.path().join(".eviq/agents")).unwrap();
        assert_eq!(extensions(dir.path()), [".claude/skills"], "an empty roles directory needs no trust");
        std::fs::write(dir.path().join(".eviq/agents/ship.md"), "---\n---\n").unwrap();
        assert_eq!(extensions(dir.path()), [".claude/skills", ".eviq/agents"]);
    }
}
