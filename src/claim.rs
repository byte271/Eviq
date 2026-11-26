//! Final replies are checked against what Eviq observed before a task ends. Two kinds of claim are
//! common, cheap to check and costly when false: that tests or the build pass, and that particular
//! files were changed or exist. A false claim goes back to the model once, with what Eviq saw.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

static SUCCESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(all |the )?(unit |integration )?(tests?|test suite|specs?) (now |all )?(pass|passes|passed|are passing|succeed|succeeded|are green)\b",
        r"|(?i)\bbuild (now )?(passes|succeeds|succeeded|is green)\b",
        r"|(?i)\b(compiles|compiled|builds) (cleanly|successfully|without (errors|warnings))\b",
        r"|(?i)\b(verified|confirmed) (that )?(it|this|the fix|everything) works\b",
        r"|测试(已经|已|都|全部|均)*通过|构建(已经|已)?成功|编译(已经|已)?通过|已(经)?验证",
    ))
    .unwrap()
});

static NEGATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(not|never|unable|cannot|without|unverified|fails?|failed|failing|should|would|once|until|if)\b|n't|未|没有|没|无法|不能|失败|应该|如果").unwrap()
});

static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([A-Za-z0-9_.\-/]+?)(?::(\d+)(?:-\d+)?)?`").unwrap());

/// Sentences that say a file was changed or created.
static CHANGED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(updated|modified|changed|fixed|edited|created|added|wrote|rewrote|renamed|moved)\b|修改|更新|修复|新增|创建|添加")
        .unwrap()
});

const EXTENSIONS: [&str; 34] = [
    "rs", "py", "js", "ts", "tsx", "jsx", "mjs", "cjs", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "swift", "md",
    "txt", "json", "toml", "yaml", "yml", "lock", "sh", "html", "css", "sql", "proto", "xml", "ini",
];

/// Sentences end at punctuation followed by a space, so `src/lib.rs` stays whole.
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?;](?:\s+|$)|[。！？；\n]").unwrap());
    END.split(text).map(str::trim).filter(|s| !s.is_empty())
}

/// Whether the reply says tests or the build pass, outside a negated or conditional sentence.
pub fn claims_success(text: &str) -> bool {
    sentences(text).any(|s| SUCCESS.is_match(s) && !NEGATION.is_match(s))
}

/// Paths the reply presents as existing or changed that do not exist in `root`. A path counts
/// when it is cited with a line number or named in a sentence that says it was changed; paths that
/// were deleted during the task are fine.
pub fn missing_paths(text: &str, root: &Path, deleted: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in sentences(text) {
        let changed = CHANGED.is_match(s);
        for c in PATH.captures_iter(s) {
            let path = c[1].trim_end_matches('/');
            let line = c.get(2).is_some();
            let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
            let looks_like_file = path.contains('/') || ext.as_deref().is_some_and(|e| EXTENSIONS.contains(&e));
            if !(line || changed) || !looks_like_file || (path.starts_with(['/', '-', '.']) && !path.starts_with("./")) {
                continue;
            }
            let rel = path.trim_start_matches("./");
            if rel.is_empty() || root.join(rel).exists() || deleted.iter().any(|d| d == rel) || out.iter().any(|o| o == rel) {
                continue;
            }
            out.push(rel.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_claims_and_their_negations() {
        for yes in
            ["All tests pass.", "The build now succeeds", "It compiles cleanly.", "所有测试已经通过。", "Fixed the bug; tests passed."]
        {
            assert!(claims_success(yes), "{yes}");
        }
        for no in [
            "I could not verify that the tests pass.",
            "Tests should pass once the migration runs.",
            "The tests fail on main.",
            "测试没有通过。",
            "I changed the parser.",
            "Run the tests if you want.",
        ] {
            assert!(!claims_success(no), "{no}");
        }
    }

    #[test]
    fn only_claimed_paths_that_do_not_exist_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "").unwrap();
        let reply = "I updated `src/lib.rs` and `src/parser.rs`. The bug was at `src/lexer.rs:42`. \
                     You could also add `docs/guide.md` later. `old.rs` was removed. See `self.items` for the cache.";
        assert_eq!(missing_paths(reply, dir.path(), &["old.rs".into()]), ["src/parser.rs", "src/lexer.rs"]);
    }
}
