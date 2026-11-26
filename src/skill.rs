//! Skills: directories holding a `SKILL.md` (YAML front matter `name` and `description`, then
//! instructions). Only names and descriptions enter the system prompt; the `skill` tool loads a
//! skill's body on demand. Compatible with the Agent Skills layout used by other agents.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::message::ToolSpec;
use crate::tools::{Ctx, Effect, Outcome, Tool, args, spec};

#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    /// The SKILL.md text of a guide compiled into Eviq; such skills have no directory.
    pub builtin: Option<&'static str>,
}

/// Task guides shipped inside the binary. Installed or project skills with the same name win.
const GUIDES: [&str; 6] = [
    include_str!("../guides/debugging.md"),
    include_str!("../guides/testing.md"),
    include_str!("../guides/refactoring.md"),
    include_str!("../guides/code-review.md"),
    include_str!("../guides/writing-docs.md"),
    include_str!("../guides/security-review.md"),
];

/// Adds the built-in guides that `found` does not already shadow.
pub fn with_guides(mut found: Vec<Skill>) -> Vec<Skill> {
    for text in GUIDES {
        if let Some(mut s) = parse(text, "")
            && !found.iter().any(|f| f.name == s.name)
        {
            s.builtin = Some(text);
            found.push(s);
        }
    }
    found
}

/// Where project skills live inside a workspace; they load only when the workspace is trusted.
pub const PROJECT_DIRS: [&str; 3] = [".eviq/skills", ".agents/skills", ".claude/skills"];

/// Every skill available in `root`: the user's installed skills, the built-in guides they do not
/// replace, then, in a trusted workspace, project skills under new names.
pub fn available(root: &Path, config: Option<&Path>, trusted: bool) -> Vec<Skill> {
    let mut out = with_guides(discover(config.map(|c| c.join("skills")).as_slice()));
    if trusted {
        let roots: Vec<PathBuf> = PROJECT_DIRS.iter().map(|d| root.join(d)).collect();
        for s in discover(&roots) {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s);
            }
        }
    }
    out
}

pub fn discover(roots: &[PathBuf]) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for r in roots {
        let Ok(entries) = std::fs::read_dir(r) else { continue };
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.join("SKILL.md").is_file()).collect();
        dirs.sort();
        for dir in dirs {
            if let Some(s) = load(&dir)
                && !out.iter().any(|o| o.name == s.name)
            {
                out.push(s);
            }
        }
    }
    out
}

fn load(dir: &Path) -> Option<Skill> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    let mut s = parse(&text, &dir.file_name()?.to_string_lossy())?;
    s.dir = dir.to_path_buf();
    Some(s)
}

fn parse(text: &str, fallback: &str) -> Option<Skill> {
    let (front, _) = split(text);
    let field = |k: &str| field(front, k);
    let name = field("name").filter(|n| !n.is_empty()).unwrap_or_else(|| fallback.to_string());
    (!name.is_empty()).then(|| Skill { name, description: field("description").unwrap_or_default(), dir: PathBuf::new(), builtin: None })
}

/// A scalar or folded (`>`, `|`) value from YAML-style front matter.
pub fn field(front: &str, k: &str) -> Option<String> {
    let lines: Vec<&str> = front.lines().collect();
    let i = lines.iter().position(|l| l.strip_prefix(k).is_some_and(|r| r.starts_with(':')))?;
    let v = lines[i][k.len() + 1..].trim();
    if v.starts_with(['>', '|']) {
        let block: Vec<&str> = lines[i + 1..].iter().take_while(|l| l.starts_with([' ', '\t']) || l.is_empty()).map(|l| l.trim()).collect();
        return Some(block.join(" ").trim().to_string());
    }
    Some(v.trim_matches(['"', '\'']).to_string())
}

/// Splits `---\nfront matter\n---\nbody`; text without front matter is all body.
pub fn split(text: &str) -> (&str, &str) {
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else { return ("", text) };
    match rest.find("\n---") {
        Some(i) => (&rest[..i], rest[i + 4..].trim_start_matches(['-', '\r', '\n'])),
        None => ("", text),
    }
}

pub fn prompt_section(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n\n# Skills\nLoad a skill with the `skill` tool before starting any task its description matches.\n");
    for k in skills {
        s.push_str(&format!("- {}: {}\n", k.name, k.description));
    }
    s
}

/// Installs every skill found at `src` (a directory or a git URL) into `dest`; returns their names.
pub fn install(src: &str, dest: &Path) -> Result<Vec<String>> {
    let tmp = tempfile::tempdir()?;
    let from = if Path::new(src).exists() {
        PathBuf::from(src)
    } else if src.contains("://") || src.starts_with("git@") {
        let to = tmp.path().join("repo");
        let ok = std::process::Command::new("git").args(["clone", "--depth", "1", "--quiet", src]).arg(&to).status()?.success();
        if !ok {
            bail!("git clone {src} failed");
        }
        to
    } else {
        bail!("{src} is neither a directory nor a git URL");
    };
    let found: Vec<Skill> = if from.join("SKILL.md").is_file() {
        load(&from).into_iter().collect()
    } else {
        ignore::WalkBuilder::new(&from)
            .max_depth(Some(4))
            .build()
            .flatten()
            .filter(|e| e.file_name() == "SKILL.md")
            .filter_map(|e| load(e.path().parent()?))
            .collect()
    };
    if found.is_empty() {
        bail!("no SKILL.md found in {src}");
    }
    std::fs::create_dir_all(dest)?;
    let mut names = Vec::new();
    for s in found {
        if s.name.contains(['/', '\\']) || s.name.starts_with('.') {
            bail!("invalid skill name {:?}", s.name);
        }
        let to = dest.join(&s.name);
        if to.exists() {
            std::fs::remove_dir_all(&to)?;
        }
        let ok = std::process::Command::new("cp").arg("-R").arg(&s.dir).arg(&to).status()?.success();
        if !ok {
            bail!("copying {} failed", s.dir.display());
        }
        let _ = std::fs::remove_dir_all(to.join(".git"));
        names.push(s.name);
    }
    Ok(names)
}

pub fn remove(name: &str, dest: &Path) -> Result<()> {
    let dir = dest.join(name);
    if name.contains(['/', '\\']) || !dir.join("SKILL.md").is_file() {
        bail!("no installed skill named {name}");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

pub struct SkillTool(pub Vec<Skill>);

#[derive(Deserialize)]
struct SkillArgs {
    name: String,
}

impl Tool for SkillTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "skill",
            "Load the full instructions of a skill listed under Skills in the system prompt.",
            json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        format!("skill {}", crate::tools::str_arg(input, "name"))
    }

    fn run<'a>(&'a self, input: Value, _: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: SkillArgs = args(input)?;
            let Some(s) = self.0.iter().find(|s| s.name == a.name) else {
                let names: Vec<&str> = self.0.iter().map(|s| s.name.as_str()).collect();
                bail!("unknown skill {:?}; available: {}", a.name, names.join(", "));
            };
            if let Some(text) = s.builtin {
                return Ok(Outcome::ok(split(text).1.trim(), format!("skill {} (built-in)", s.name)));
            }
            let text = std::fs::read_to_string(s.dir.join("SKILL.md"))?;
            let mut files: Vec<String> = ignore::WalkBuilder::new(&s.dir)
                .max_depth(Some(3))
                .build()
                .flatten()
                .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && e.file_name() != "SKILL.md")
                .map(|e| e.path().display().to_string())
                .collect();
            files.sort();
            let extra = if files.is_empty() { String::new() } else { format!("\n\nFiles in this skill:\n{}", files.join("\n")) };
            Ok(Outcome::ok(format!("{}{extra}", split(&text).1.trim()), format!("skill {}", s.name)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guides_load_and_yield_to_installed_skills() {
        let all = with_guides(Vec::new());
        assert_eq!(all.len(), GUIDES.len());
        assert!(all.iter().all(|s| !s.description.is_empty() && s.builtin.is_some()));
        let mine = Skill { name: "debugging".into(), description: "mine".into(), dir: PathBuf::from("/x"), builtin: None };
        let merged = with_guides(vec![mine]);
        assert_eq!(merged.iter().filter(|s| s.name == "debugging").count(), 1);
        assert_eq!(merged[0].description, "mine");
    }

    #[test]
    fn discovers_installs_and_removes() {
        let src = tempfile::tempdir().unwrap();
        let dir = src.path().join("pack/deploy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: deploy\ndescription: >-\n  Ship\n  it\n---\n# Steps\nRun make.\n").unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert_eq!(install(src.path().to_str().unwrap(), dest.path()).unwrap(), ["deploy"]);
        let found = discover(&[dest.path().to_path_buf()]);
        assert_eq!((found[0].name.as_str(), found[0].description.as_str()), ("deploy", "Ship it"));
        assert_eq!(split(&std::fs::read_to_string(dest.path().join("deploy/SKILL.md")).unwrap()).1, "# Steps\nRun make.\n");
        remove("deploy", dest.path()).unwrap();
        assert!(discover(&[dest.path().to_path_buf()]).is_empty());
    }
}
