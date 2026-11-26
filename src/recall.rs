//! `recall`: search this workspace's earlier sessions, so work and decisions from before are not
//! lost when a session ends. Local and deterministic: the logs on disk are searched by words, no
//! summaries are generated and nothing leaves the machine.

use std::fmt::Write;

use serde_json::{Value, json};

use crate::agent::Agent;
use crate::message::{Role, ToolSpec};
use crate::session::{self, Session};
use crate::tools::{Outcome, clip, spec};

/// Sessions searched per call, newest first.
const SESSIONS: usize = 200;
const LINE_CHARS: usize = 240;

pub(crate) fn spec_for() -> ToolSpec {
    spec(
        "recall",
        "Search earlier sessions in this workspace (the user's prompts, replies, tool summaries and notes) \
         for words, best matches first. Use it when the user refers to earlier work, or before redoing an \
         investigation that may already have been done.",
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Words to look for; every word counts"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20}
            },
            "required": ["query"]
        }),
    )
}

/// The searchable lines of a session: what was asked, answered, done and noted.
fn lines(s: &Session) -> Vec<String> {
    let mut out = Vec::new();
    for m in &s.messages {
        match m.role {
            Role::User if m.is_prompt() => out.push(format!("User: {}", m.words().trim())),
            Role::User => {}
            Role::Assistant => {
                let text = m.text();
                if !text.trim().is_empty() {
                    out.push(format!("Assistant: {}", text.trim()));
                }
                for (id, name, _) in m.tool_uses() {
                    out.push(format!("· {}", s.summaries.get(id).map_or(name, String::as_str)));
                }
            }
        }
    }
    out.extend(s.notes.iter().map(|n| format!("Note [{}]: {}", n.kind, n.text)));
    out
}

impl Agent {
    pub(crate) fn recall_tool(&self, input: &Value) -> Outcome {
        let Some(dir) = &self.session.dir else { return Outcome::fail("this session is not saved, so there are no earlier sessions") };
        let query = input.get("query").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().filter(|t| t.chars().count() >= 2).collect();
        if terms.is_empty() {
            return Outcome::fail("`query` needs at least one word of two or more characters");
        }
        let limit = input.get("limit").and_then(Value::as_u64).map_or(5, |n| n.clamp(1, 20) as usize);
        let mut hits: Vec<(usize, u64, String, String, Vec<String>)> = Vec::new();
        for path in session::list(dir).into_iter().take(SESSIONS) {
            if path.file_stem().is_some_and(|s| s.to_string_lossy() == self.session.id) {
                continue;
            }
            let Ok(s) = Session::open(&path) else { continue };
            let mut matched: Vec<(usize, String)> = lines(&s)
                .into_iter()
                .filter_map(|l| {
                    let lower = l.to_lowercase();
                    let n = terms.iter().filter(|t| lower.contains(**t)).count();
                    (n > 0).then(|| (n, l.chars().take(LINE_CHARS).collect::<String>()))
                })
                .collect();
            if matched.is_empty() {
                continue;
            }
            let all = s.messages.iter().map(|m| m.text().to_lowercase()).collect::<String>();
            let covered = terms.iter().filter(|t| all.contains(**t)).count();
            matched.sort_by_key(|m| std::cmp::Reverse(m.0));
            let score = covered * 100 + matched.len().min(50);
            let title = s.title().lines().next().unwrap_or("").chars().take(80).collect();
            hits.push((score, s.created, s.id.clone(), title, matched.into_iter().take(4).map(|(_, l)| l).collect()));
        }
        if hits.is_empty() {
            return Outcome::ok(format!("No earlier session mentions {query:?}."), format!("recall {query:?}: nothing"));
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let n = hits.len().min(limit);
        let mut out = String::new();
        for (_, created, id, title, lines) in hits.into_iter().take(limit) {
            let _ = writeln!(out, "## {id} ({}) {title}", session::timestamp(created));
            for l in lines {
                let _ = writeln!(out, "  {}", l.replace('\n', " "));
            }
        }
        Outcome::ok(clip(&out, 8_000), format!("recall {query:?}: {n} sessions"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Message;
    use crate::session::Record;

    #[tokio::test]
    async fn earlier_sessions_are_found_by_words() {
        let dir = tempfile::tempdir().unwrap();
        let a = crate::agent::tests::agent(dir.path(), vec![]);
        let sessions = a.session.dir.clone().unwrap();
        let mut old = Session::create(&sessions, a.root()).unwrap();
        old.record(Record::Msg { m: Message::user_text("Why does the parser drop quoted hashes?") }).unwrap();
        old.record(Record::Msg {
            m: Message {
                role: Role::Assistant,
                blocks: vec![crate::message::Block::Text { text: "The comment scan ignored quotes.".into() }],
            },
        })
        .unwrap();
        let o = a.recall_tool(&json!({"query": "parser quotes"}));
        assert!(!o.error && o.content.contains("User: Why does the parser drop quoted hashes?"), "{}", o.content);
        assert!(a.recall_tool(&json!({"query": "kubernetes"})).content.starts_with("No earlier session"));
    }
}
