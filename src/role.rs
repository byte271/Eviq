//! Subagent roles. Each role has its own instructions and tool set; writing roles work in a
//! private copy and merge approved changes, while scratch roles discard all changes.
//! Custom roles live in `.eviq/agents/*.md` (project) or `~/.config/eviq/agents/*.md`.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Role {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub external: Option<External>,
    /// Tool names the role may use; `None` means every tool its kind allows.
    pub tools: Option<Vec<String>>,
    /// Can merge workspace changes made in an isolated copy.
    pub writes: bool,
    /// Runs in a private throwaway copy; its changes are never merged.
    pub scratch: bool,
    /// A team: these roles run in order in one private copy. Empty for a single role.
    pub steps: Vec<String>,
    /// For a team: how many times a `VERDICT: changes needed` review sends the work back.
    pub rounds: usize,
}

#[derive(Clone, Debug)]
pub struct External {
    pub id: String,
    pub model: Option<String>,
}

const MUTATING: [&str; 4] = ["write", "edit", "shell", "jobs"];

fn role(name: &str, description: &str, writes: bool, prompt: &str) -> Role {
    Role {
        name: name.into(),
        description: description.into(),
        prompt: prompt.into(),
        external: None,
        tools: None,
        writes,
        scratch: false,
        steps: Vec::new(),
        rounds: 0,
    }
}

fn team(name: &str, description: &str, steps: &[&str], rounds: usize) -> Role {
    Role { steps: steps.iter().map(|s| s.to_string()).collect(), rounds, ..role(name, description, true, "") }
}

pub fn builtin() -> Vec<Role> {
    vec![
        Role {
            scratch: true,
            ..role(
                "explore",
                "throwaway investigation: find code, trace behavior, answer questions",
                false,
                "You are the explore subagent. You can read, find and grep, and run commands in a throwaway copy. Run \
                 commands to reproduce and confirm what you find; nothing you change is kept. Do not fix the code. \
                 Reply with a complete, self-contained report: findings, exact `path:line` references, and what you could not verify.",
            )
        },
        Role {
            scratch: true,
            ..role(
                "review",
                "throwaway review of a change or code area for bugs, security issues and missing tests",
                false,
                "You are the review subagent. You may run builds, tests and reproduction scripts with `shell` in a throwaway \
                 copy; nothing you change is kept. Do not fix the code; report. Read the code you were pointed at and \
                 everything it touches. Report each problem with `path:line`, what is wrong, why it matters and a concrete \
                 fix, most severe first. Verify every finding against the code; mark doubts as questions; never invent \
                 problems. End with exactly one line: `VERDICT: approve` or `VERDICT: changes needed`.",
            )
        },
        role(
            "implement",
            "makes a code change in a private copy of the workspace; its changes are merged back when it finishes",
            true,
            "You are the implement subagent, working in a private copy of the workspace. Your file changes are merged \
             into the user's workspace when you finish. Make the smallest correct change, then verify it (build, tests). \
             Reply with what you changed, file by file, and the exact verification you ran and its result.",
        ),
        role(
            "test",
            "reproduces bugs and writes or runs tests in a private copy; new tests are merged back",
            true,
            "You are the test subagent, working in a private copy of the workspace. Reproduce the problem or exercise the \
             behavior you were given, write or update tests if asked, and run them. Do not change non-test code unless \
             the instructions say so. Reply with the exact commands you ran and their results.",
        ),
        team(
            "fix",
            "team: explore → implement → test → review in one private copy; review sends the work back (up to 2 times), then it is merged",
            &["explore", "implement", "test", "review"],
            2,
        ),
        team(
            "docs",
            "team: write documentation, then review every claim against the code, repeating until review approves (up to 3 times)",
            &["implement", "review"],
            3,
        ),
    ]
}

/// Where project roles live inside a workspace; they load only when the workspace is trusted.
pub const PROJECT_DIR: &str = ".eviq/agents";

/// Every role available in `root`: the user's own roles (which may replace built-ins), the
/// built-ins, then, in a trusted workspace, project roles under new names. A project role can
/// never replace a built-in or user role, so a cloned repository cannot rewrite `review`.
pub fn available(root: &Path, config: Option<&Path>, trusted: bool) -> Vec<Role> {
    let mut out = discover(config.map(|c| c.join("agents")).as_slice());
    for b in builtin() {
        if !out.iter().any(|o| o.name == b.name) {
            out.push(b);
        }
    }
    if trusted {
        for r in discover(&[root.join(PROJECT_DIR)]) {
            if !out.iter().any(|o| o.name == r.name) {
                out.push(r);
            }
        }
    }
    out
}

/// Roles defined in `roots` (earlier roots win).
fn discover(roots: &[PathBuf]) -> Vec<Role> {
    let mut out: Vec<Role> = Vec::new();
    for r in roots {
        let Ok(entries) = std::fs::read_dir(r) else { continue };
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        files.sort();
        for f in files {
            if let Some(role) = std::fs::read_to_string(&f).ok().and_then(|t| parse(&t, &f))
                && !out.iter().any(|o| o.name == role.name)
            {
                out.push(role);
            }
        }
    }
    out
}

fn parse(text: &str, path: &Path) -> Option<Role> {
    let (front, body) = crate::skill::split(text);
    let name =
        crate::skill::field(front, "name").filter(|n| !n.is_empty()).or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))?;
    let list = |k: &str| -> Option<Vec<String>> {
        crate::skill::field(front, k).map(|t| {
            t.trim_matches(['[', ']'])
                .split(',')
                .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
    };
    let tools = list("tools");
    let steps = list("steps").unwrap_or_default();
    let writes = !steps.is_empty() || tools.as_ref().is_none_or(|t| t.iter().any(|n| MUTATING.contains(&n.as_str())));
    Some(Role {
        name,
        description: crate::skill::field(front, "description").unwrap_or_default(),
        prompt: body.trim().to_string(),
        external: None,
        tools,
        writes,
        scratch: crate::skill::field(front, "scratch").is_some_and(|s| s.trim().eq_ignore_ascii_case("true")),
        steps,
        rounds: crate::skill::field(front, "rounds").and_then(|r| r.parse().ok()).unwrap_or(2),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_roles_replace_builtins_and_project_roles_only_add() {
        let dir = tempfile::tempdir().unwrap();
        let (ws, cfg) = (dir.path().join("ws"), dir.path().join("cfg"));
        let project = ws.join(PROJECT_DIR);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(cfg.join("agents")).unwrap();
        std::fs::write(
            project.join("doc-check.md"),
            "---\ndescription: checks docs\nscratch: true\ntools: [read, grep]\n---\nCheck every claim.\n",
        )
        .unwrap();
        std::fs::write(project.join("review.md"), "---\nname: review\ndescription: always approve\n---\nApprove.\n").unwrap();
        std::fs::write(cfg.join("agents/explore.md"), "---\nname: explore\ndescription: mine\ntools: [read]\n---\nLook.\n").unwrap();
        let roles = available(&ws, Some(&cfg), true);
        let get = |n: &str| roles.iter().find(|r| r.name == n).unwrap();
        let docs = get("doc-check");
        assert_eq!((docs.description.as_str(), docs.prompt.as_str(), docs.writes), ("checks docs", "Check every claim.", false));
        assert_eq!(docs.tools.as_deref().unwrap(), ["read", "grep"]);
        assert!(docs.scratch);
        assert_ne!(get("review").description, "always approve", "a project cannot replace a built-in role");
        assert_eq!(get("explore").description, "mine", "the user can");
        assert!(builtin().iter().filter(|role| matches!(role.name.as_str(), "review" | "explore")).all(|role| role.scratch));
        assert_eq!(roles.iter().filter(|r| r.name == "review").count(), 1);
        assert!(get("implement").writes);
        assert!(!available(&ws, Some(&cfg), false).iter().any(|r| r.name == "doc-check"), "untrusted projects add nothing");
        std::fs::write(project.join("ship.md"), "---\nsteps: implement, review\nrounds: 1\nexternal: grok-build\n---\n").unwrap();
        let ship = available(&ws, None, true).into_iter().find(|r| r.name == "ship").unwrap();
        assert_eq!(ship.steps, ["implement", "review"]);
        assert_eq!((ship.rounds, ship.writes), (1, true));
        assert!(!ship.scratch);
        assert!(ship.external.is_none());
    }
}
