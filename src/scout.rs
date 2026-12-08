//! The scout: a fast, cheap model that helps the main one without being trusted like it.
//!
//! It answers simple questions (routing), and only when a deterministic check says the request is
//! one; its answer joins the conversation as plain text, without tool calls or reasoning blocks,
//! so nothing it produces can corrupt the main model's history. When a question turns out to need
//! files or commands it says ESCALATE and the main model takes over.
//!
//! It also suggests habits, but a suggestion is kept only if the user's quoted words really appear
//! in their messages, and it is saved only after the user confirms it.

use anyhow::Result;
use serde::Deserialize;

use crate::cancel::Cancel;
use crate::message::{Block, Message, Request};
use crate::provider::Provider;

const ASK: &[&str] = &[
    "what",
    "why",
    "how",
    "when",
    "where",
    "who",
    "which",
    "whose",
    "is",
    "are",
    "was",
    "can",
    "could",
    "should",
    "would",
    "does",
    "do",
    "did",
    "explain",
    "define",
    "tell me",
    "what's",
    "whats",
    "hi",
    "hello",
    "hey",
    "thanks",
    "thank you",
];
const DO: &[&str] = &[
    "fix",
    "add",
    "implement",
    "refactor",
    "change",
    "update",
    "write",
    "create",
    "remove",
    "delete",
    "rename",
    "make",
    "build",
    "run",
    "test",
    "debug",
    "install",
    "upgrade",
    "migrate",
    "deploy",
    "commit",
    "push",
    "merge",
    "edit",
    "move",
    "convert",
    "generate",
    "set up",
    "setup",
    "configure",
    "please",
    "can you",
    "could you",
    "would you",
    "go ahead",
    "do it",
    "continue",
];
const ASK_ZH: &[&str] = &["什么", "为什么", "怎么", "如何", "是否", "吗", "呢", "哪", "谁", "解释", "介绍", "你好", "谢谢"];
const DO_ZH: &[&str] = &[
    "修复",
    "添加",
    "实现",
    "重构",
    "修改",
    "更新",
    "写",
    "创建",
    "删除",
    "重命名",
    "运行",
    "测试",
    "调试",
    "安装",
    "升级",
    "迁移",
    "部署",
    "提交",
    "合并",
    "编辑",
    "移动",
    "转换",
    "生成",
    "配置",
    "帮我",
    "继续",
    "改",
];

/// Whether a request is simple enough for the scout: a short question or a pleasantry that names
/// no code, file or error and asks for no change. Anything else goes to the main model.
pub fn simple(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 280 || t.lines().count() > 3 {
        return false;
    }
    let lower = t.to_lowercase();
    // Code, paths, errors and logs need the main model and its tools.
    let technical = t.contains('`')
        || t.contains("::")
        || t.contains("()")
        || t.contains(['{', '}', ';', '@', '$'])
        || t.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).any(|w| {
            w.contains('/')
                || w.contains('\\')
                || (w.contains('.')
                    && w.rsplit('.').next().is_some_and(|e| (1..=4).contains(&e.len()) && e.chars().all(char::is_alphanumeric)))
        })
        || [
            "error",
            "panic",
            "traceback",
            "exception",
            "failed",
            "failing",
            "crash",
            "stack trace",
            "this repo",
            "this project",
            "this code",
            "my code",
            "the code",
            "our code",
            "in this file",
        ]
        .iter()
        .any(|k| lower.contains(k))
        || ["报错", "错误", "异常", "崩溃", "这个项目", "这段代码", "代码"].iter().any(|k| t.contains(k));
    if technical {
        return false;
    }
    let bare = lower.trim_end_matches(['!', '.', '?', '。', '！', '？', ' ']);
    let starts =
        |words: &[&str]| words.iter().any(|w| bare == *w || lower.starts_with(&format!("{w} ")) || lower.starts_with(&format!("{w},")));
    if starts(DO) || DO_ZH.iter().any(|w| t.starts_with(w)) {
        return false;
    }
    let question = t.ends_with('?') || t.ends_with('？') || starts(ASK) || ASK_ZH.iter().any(|w| t.contains(w));
    question && !DO_ZH.iter().any(|w| t.contains(w))
}

pub const ESCALATE: &str = "ESCALATE";

/// The instruction that comes with a routed question.
pub fn note(question: &str) -> String {
    format!(
        "[Eviq] Answer this directly and briefly from the conversation so far and general knowledge, without tools. \
         If a good answer needs reading files, running commands or changing anything, reply with exactly {ESCALATE} and nothing else.\n\n{question}"
    )
}

/// The scout's answer is usable unless it is empty or passes the question on.
pub fn usable(answer: &str) -> bool {
    let a = answer.trim();
    !a.is_empty() && !a.starts_with(ESCALATE)
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Habit {
    pub kind: String,
    pub text: String,
    pub evidence: String,
}

const HABITS: &str = "You read a developer's recent messages to a coding assistant and find lasting preferences: tools they \
use or avoid, languages, code style, workflow, how they like answers. Only include a preference the messages state or clearly \
show, not guesses, and none that is already known. Reply with a JSON array, each item {\"kind\": \"habit\" | \"like\" | \
\"dislike\", \"text\": \"short statement\", \"evidence\": \"the user's exact words that show it\"}. Reply [] when there is none.";

fn normal(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Keeps a suggested habit only if its evidence is a real quote from the user, its kind is one
/// memory accepts, and it is not known already.
pub fn verify(found: Vec<Habit>, said: &[String], known: &str) -> Vec<Habit> {
    let said: Vec<String> = said.iter().map(|s| normal(s)).collect();
    let known = known.to_lowercase();
    found
        .into_iter()
        .filter(|h| {
            let quote = normal(&h.evidence);
            crate::memory::KINDS.contains(&h.kind.as_str())
                && quote.chars().count() >= 3
                && !h.text.trim().is_empty()
                && h.text.chars().count() <= 200
                && said.iter().any(|s| s.contains(&quote))
                && !known.contains(&h.text.trim().to_lowercase())
        })
        .take(3)
        .collect()
}

/// Asks the scout which habits the user's recent messages show; only verified ones come back.
pub async fn habits(scout: &Provider, said: &[String], known: &str) -> Result<Vec<Habit>> {
    let mut body = String::from("Known already:\n");
    body.push_str(if known.trim().is_empty() { "(nothing)\n" } else { known });
    body.push_str("\nRecent messages:\n");
    for s in said {
        body.push_str(&format!("- {}\n", s.chars().take(600).collect::<String>()));
    }
    let req = Request {
        system: HABITS.into(),
        messages: vec![Message::user_text(body)],
        tools: Vec::new(),
        max_tokens: 800,
        thinking_budget: None,
        temperature: None,
        require_tool: false,
        stop_at_fence: false,
        server_stop_sentinel: false,
        context_window: None,
        response_schema: None,
    };
    let done = scout.complete(&req, &mut |_| {}, &Cancel::default()).await?;
    let text: String =
        done.message.blocks.iter().filter_map(|b| if let Block::Text { text } = b { Some(text.as_str()) } else { None }).collect();
    let json = text.find('[').and_then(|a| text.rfind(']').map(|b| &text[a..=b])).unwrap_or("[]");
    let found: Vec<Habit> = serde_json::from_str(json).unwrap_or_default();
    Ok(verify(found, said, known))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_simple_questions_are_routed() {
        for q in ["what is a monad?", "Why is the sky blue?", "explain RAII briefly", "thanks!", "什么是闭包？", "hi"] {
            assert!(simple(q), "{q}");
        }
        for q in [
            "fix the failing test",
            "why does `parse()` panic?",
            "what does src/main.rs do?",
            "can you add a --verbose flag?",
            "how does this code handle errors?",
            "帮我修复这个错误",
            "为什么代码报错了？",
            "what is wrong with config.toml?",
            "",
            &"why ".repeat(100),
        ] {
            assert!(!simple(q), "{q}");
        }
        assert!(!usable("ESCALATE") && !usable("  ") && usable("A monad is…"));
    }

    #[test]
    fn habits_need_the_users_own_words() {
        let said = vec!["Please always use pnpm, never npm.".to_string(), "I like short answers".to_string()];
        let found = vec![
            Habit { kind: "habit".into(), text: "uses pnpm".into(), evidence: "always use pnpm".into() },
            Habit { kind: "like".into(), text: "short answers".into(), evidence: "I like  SHORT answers".into() },
            Habit { kind: "habit".into(), text: "uses vim".into(), evidence: "I use vim".into() },
            Habit { kind: "mood".into(), text: "happy".into(), evidence: "Please".into() },
        ];
        let kept = verify(found.clone(), &said, "");
        assert_eq!(kept.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(), ["uses pnpm", "short answers"]);
        assert_eq!(verify(found, &said, "1. [habit] uses pnpm\n").len(), 1, "known habits are not suggested again");
    }
}
