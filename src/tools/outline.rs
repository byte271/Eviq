//! `outline`: the symbol skeleton of a file or directory (types, functions, methods with their
//! anchors), so the model can navigate a large codebase without reading every line.

use std::fmt::Write as _;
use std::sync::LazyLock;

use anyhow::Result;
use futures_util::future::BoxFuture;
use rayon::prelude::*;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Effect, Outcome, Tool, args, clip, is_binary, open_read_path, read_open_file, scoped_file, spec, str_arg};
use crate::anchor::tag;
use crate::message::ToolSpec;
use crate::snapshot::{MAX_FILE, walk};

const MAX_CHARS: usize = 30_000;
/// Files up to this many lines are returned whole: their outline would save nothing.
const SHORT: usize = 150;

/// Declaration patterns per language family, applied to single lines.
pub(crate) fn pattern(ext: &str) -> Option<&'static Regex> {
    macro_rules! re {
        ($name:ident, $src:expr) => {{
            static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($src).unwrap());
            &*$name
        }};
    }
    Some(match ext {
        "rs" => re!(
            RS,
            r"^\s*(pub(\([^)]*\))?\s+)?((async|const|unsafe|extern\s+\S+)\s+)*(fn|struct|enum|trait|impl|mod|type|union|macro_rules!)\b"
        ),
        "py" | "pyi" => re!(PY, r"^\s*(async\s+)?(def|class)\s+\w"),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => re!(
            JS,
            r"^\s*(export\s+(default\s+)?)?((async|abstract|declare)\s+)*(function\*?|class|interface|type|enum|namespace)\s+\w|^\s*(export\s+)?(const|let)\s+\w+\s*(:[^=]+)?=\s*(async\s+)?(\([^)]*\)|\w+)\s*(:[^=]+)?=>|^\s+(public |private |protected |static |async |readonly |get |set )*#?\w+\s*\([^)]*\)\s*(:[^{;]+)?\{\s*$"
        ),
        "go" => re!(GO, r"^(func|type)\s"),
        "java" | "kt" | "kts" | "cs" | "scala" | "swift" | "dart" => re!(
            JVM,
            r"^\s*((public|private|protected|internal|static|final|abstract|open|override|sealed|data|async|virtual|partial|suspend)\s+)*(class|interface|enum|record|struct|object|fun|func|def|extension|protocol)\s+\w|^\s+((public|private|protected|internal|static|final|abstract|override|async|virtual|synchronized)\s+)+[\w<>\[\],. ?]+\s+\w+\s*\("
        ),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" => re!(
            C,
            r"^(class|struct|union|enum|namespace|typedef)\b|^[A-Za-z_][\w:<>,*& ]*[\s*&]\**[A-Za-z_][\w:~]*\s*\([^;]*$|^\s*(class|struct)\s+\w+[^;]*$"
        ),
        "rb" => re!(RB, r"^\s*(def|class|module)\s"),
        "php" => re!(PHP, r"^\s*((abstract|final|public|private|protected|static)\s+)*(function|class|interface|trait|enum)\s+\w"),
        "lua" => re!(LUA, r"^\s*(local\s+)?function\s"),
        "ex" | "exs" => re!(EX, r"^\s*(defmodule|defp?|defmacrop?|defprotocol|defimpl)\s"),
        "hs" => re!(HS, r"^(data|newtype|type|class|instance)\s|^[a-z]\w*\s*::"),
        "sh" | "bash" | "zsh" => re!(SH, r"^\s*(function\s+\w+|\w+\s*\(\)\s*\{)"),
        "md" | "mdx" => re!(MD, r"^#{1,4}\s"),
        "sql" => re!(SQL, r"(?i)^\s*create\s+(or\s+replace\s+)?(table|view|function|procedure|index|type)\b"),
        "proto" => re!(PROTO, r"^\s*(message|service|enum|rpc)\s"),
        _ => return None,
    })
}

fn outline(text: &str, ext: &str) -> String {
    let Some(re) = pattern(ext) else { return String::new() };
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let first = line.split(|c: char| !c.is_alphanumeric() && c != '_').find(|w| !w.is_empty()).unwrap_or("");
        let control = ["if", "for", "while", "switch", "catch", "return", "else", "do", "with", "foreach"].contains(&first);
        if re.is_match(line) && !control && line.len() < 400 {
            let sig = line.trim_end().trim_end_matches('{').trim_end();
            let _ = writeln!(out, "{}:{}|{sig}", i + 1, tag(line));
        }
    }
    out
}

pub struct Outline;

#[derive(Deserialize)]
struct OutlineArgs {
    #[serde(default)]
    path: Option<String>,
}

impl Tool for Outline {
    fn spec(&self) -> ToolSpec {
        spec(
            "outline",
            "Show the declarations (types, functions, methods, headings) of a file, or of every source \
             file under a directory, as anchored lines. Use it to map unfamiliar code before reading, \
             then `read` with `offset` around the symbols that matter. Anchors are valid for `edit`.",
            json!({
                "type": "object",
                "properties": {"path": {"type": "string", "description": "File or directory (default: workspace root)"}}
            }),
        )
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Read
    }

    fn title(&self, input: &Value) -> String {
        let p = str_arg(input, "path");
        format!("outline {}", if p.is_empty() { "." } else { p })
    }

    fn run<'a>(&'a self, input: Value, cx: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move {
            let a: OutlineArgs = args(input)?;
            let target = cx.path(a.path.as_deref().unwrap_or("."));
            let file = open_read_path(&target)?;
            let single = file.metadata()?.is_file();
            let single_bytes = single.then(|| read_open_file(&file, MAX_FILE).ok()).flatten();
            if let Some(bytes) = &single_bytes
                && bytes.len() <= MAX_CHARS
                && let Ok(text) = std::str::from_utf8(bytes)
                && text.lines().count() <= SHORT
            {
                let rel = cx.rel(&target);
                let n = text.lines().count();
                let safe = crate::redact::redact(text);
                if safe == text {
                    cx.state.lock().unwrap().seen.insert(target.clone(), crate::snapshot::Digest::of(text.as_bytes()));
                }
                return Ok(Outcome::ok(
                    format!("{rel} ({n} lines):\n{}", crate::anchor::render(1, safe.lines())),
                    format!("outline {rel} (whole file, {n} lines)"),
                ));
            }
            let scope = if target.starts_with(&cx.root) { &cx.root } else { &target };
            let files = if single { vec![cx.rel(&target)] } else { walk(scope, &target)? };
            let parts: Vec<(String, String)> = files
                .par_iter()
                .filter_map(|rel| {
                    let ext = rel.rsplit_once('.')?.1.to_ascii_lowercase();
                    pattern(&ext)?;
                    let bytes = if single {
                        std::borrow::Cow::Borrowed(single_bytes.as_deref()?)
                    } else {
                        let path = scoped_file(scope, &scope.join(rel))?;
                        std::borrow::Cow::Owned(read_open_file(&open_read_path(&path).ok()?, MAX_FILE).ok()?)
                    };
                    if is_binary(&bytes) {
                        return None;
                    }
                    let o = outline(&String::from_utf8_lossy(&bytes), &ext);
                    (!o.is_empty()).then(|| (rel.clone(), o))
                })
                .collect();
            let symbols: usize = parts.iter().map(|(_, o)| o.lines().count()).sum();
            let mut body = String::new();
            for (rel, o) in &parts {
                let _ = write!(body, "## {rel}\n{o}\n");
            }
            if body.is_empty() {
                body = "No declarations found (unsupported language or no source files).".into();
            }
            let what = a.path.as_deref().unwrap_or(".");
            Ok(Outcome::ok(clip(&body, MAX_CHARS), format!("outline {what} ({symbols} symbols in {} files)", parts.len())))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str, ext: &str) -> Vec<String> {
        outline(text, ext).lines().map(|l| l.split_once('|').unwrap().1.trim().to_string()).collect()
    }

    #[test]
    fn finds_declarations_across_languages() {
        let rs = "use x;\npub struct A {\n    f: u8,\n}\nimpl A {\n    pub(crate) async fn go(&self) {\n        let y = 1;\n    }\n}\n";
        assert_eq!(names(rs, "rs"), ["pub struct A", "impl A", "pub(crate) async fn go(&self)"]);
        let py = "import os\nclass C:\n    def m(self):\n        x = 1\nasync def f():\n    pass\n";
        assert_eq!(names(py, "py"), ["class C:", "def m(self):", "async def f():"]);
        let ts = "export const add = (a: number, b: number): number => a + b;\nexport default class Box {\n  open(x: string): void {\n    if (x) {\n  }\n}\n";
        assert_eq!(
            names(ts, "ts"),
            ["export const add = (a: number, b: number): number => a + b;", "export default class Box", "open(x: string): void"]
        );
        assert_eq!(names("package m\nfunc (s *S) Run() error {\n\treturn nil\n}\n", "go"), ["func (s *S) Run() error"]);
        let line = outline(rs, "rs").lines().nth(2).unwrap().to_string();
        assert!(line.starts_with("6:"), "{line}");
    }
}
