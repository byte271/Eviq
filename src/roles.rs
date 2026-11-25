//! Subagent roles. Each role has its own instructions and tool set; roles that change files work
//! in a private copy of the workspace, and their changes are merged back when they finish.
//! Custom roles live in `.eviq/agents/*.md` (project) or `~/.config/eviq/agents/*.md`.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Role {
    pub name: String,
    pub description: String,
    pub prompt: String,
    /// Tool names the role may use; `None` means every tool its kind allows.
    pub tools: Option<Vec<String>>,
    /// Changes files or runs commands, so it works in an isolated copy.
    pub writes: bool,
}

const MUTATING: [&str; 4] = ["write", "edit", "shell", "jobs"];

fn role(name: &str, description: &str, writes: bool, prompt: &str) -> Role {
    Role { name: name.into(), description: description.into(), prompt: prompt.into(), tools: None, writes }
}

pub fn builtin() -> Vec<Role> {
    vec![
        role(
            "explore",
            "read-only investigation: find code, trace behavior, answer questions",
            false,
            "You are the explore subagent. You can read, find and grep but not change anything. Investigate, then reply \
             with a complete, self-contained report: findings, exact `path:line` references, and what you could not verify.",
        ),
        role(
            "review",
            "read-only review of a change or code area for bugs, security issues and missing tests",
            false,
            "You are the review subagent. You cannot change files. Read the code you were pointed at and everything it \
             touches. Report each problem with `path:line`, what is wrong, why it matters and a concrete fix, most severe \
             first. Verify every finding against the code; mark doubts as questions; never invent problems. End with \
             exactly one line: `VERDICT: approve` or `VERDICT: changes needed`.",
        ),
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
    ]
}

pub fn roots(root: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    let mut v = vec![root.join(".eviq/agents")];
    v.extend(config.map(|c| c.join("agents")));
    v
}

/// Custom roles from `roots` (earlier roots win), then the built-in roles they do not replace.
pub fn discover(roots: &[PathBuf]) -> Vec<Role> {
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
    for b in builtin() {
        if !out.iter().any(|o| o.name == b.name) {
            out.push(b);
        }
    }
    out
}

fn parse(text: &str, path: &Path) -> Option<Role> {
    let (front, body) = crate::skills::split(text);
    let name =
        crate::skills::field(front, "name").filter(|n| !n.is_empty()).or_else(|| Some(path.file_stem()?.to_string_lossy().into_owned()))?;
    let tools: Option<Vec<String>> = crate::skills::field(front, "tools").map(|t| {
        t.trim_matches(['[', ']']).split(',').map(|s| s.trim().trim_matches(['"', '\'']).to_string()).filter(|s| !s.is_empty()).collect()
    });
    let writes = tools.as_ref().is_none_or(|t| t.iter().any(|n| MUTATING.contains(&n.as_str())));
    Some(Role {
        name,
        description: crate::skills::field(front, "description").unwrap_or_default(),
        prompt: body.trim().to_string(),
        tools,
        writes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_roles_parse_and_replace_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join(".eviq/agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("docs.md"), "---\ndescription: checks docs\ntools: [read, grep]\n---\nCheck every claim.\n").unwrap();
        std::fs::write(agents.join("review.md"), "---\nname: review\ndescription: strict\n---\nBe strict.\n").unwrap();
        let roles = discover(&roots(dir.path(), None));
        let get = |n: &str| roles.iter().find(|r| r.name == n).unwrap();
        let docs = get("docs");
        assert_eq!((docs.description.as_str(), docs.prompt.as_str(), docs.writes), ("checks docs", "Check every claim.", false));
        assert_eq!(docs.tools.as_deref().unwrap(), ["read", "grep"]);
        assert_eq!(get("review").description, "strict");
        assert!(get("review").writes, "a custom role without a tool list may use every tool");
        assert_eq!(roles.iter().filter(|r| r.name == "review").count(), 1);
        assert!(get("implement").writes && !get("explore").writes);
    }
}
