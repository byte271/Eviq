//! A quick parse of a file right after an edit, with a checker the machine already has, so an edit
//! that breaks the syntax is caught at the step that made it instead of steps later.

use std::path::Path;
use std::time::Duration;

/// Why `path` does not parse, in at most a dozen lines; `None` when it parses or when there is no
/// checker for its kind here.
pub async fn check(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        // JSON with comments (tsconfig, VS Code settings) is not JSON; leave those alone.
        "json" if !name.starts_with("tsconfig") && !name.starts_with("jsconfig") && !path.to_string_lossy().contains(".vscode") => {
            let text = std::fs::read_to_string(path).ok()?;
            serde_json::from_str::<serde_json::Value>(&text).err().map(|e| format!("invalid JSON: {e}"))
        }
        "toml" => {
            let text = std::fs::read_to_string(path).ok()?;
            text.parse::<toml::Table>().err().map(|e| format!("invalid TOML: {}", e.to_string().trim()))
        }
        "py" | "pyi" => {
            if let Some(e) = run("python3", &["-c", "import ast,sys; ast.parse(open(sys.argv[1],'rb').read(), sys.argv[1])"], path).await {
                return Some(e);
            }
            // Names that are used but never defined or imported: made-up functions, typos.
            if !pyflakes() {
                return None;
            }
            let out = run("python3", &["-m", "pyflakes"], path).await?;
            let undefined: Vec<&str> = out.lines().filter(|l| l.contains("undefined name")).take(10).collect();
            (!undefined.is_empty()).then(|| undefined.join("\n"))
        }
        "js" | "mjs" | "cjs" => run("node", &["--check"], path).await,
        "sh" | "bash" => run("bash", &["-n"], path).await,
        "rb" => run("ruby", &["-c"], path).await,
        "php" => run("php", &["-l"], path).await,
        "go" => run("gofmt", &["-e", "-l"], path).await,
        "rs" => {
            let edition = edition(path);
            let out = run("rustfmt", &["--edition", &edition, "--emit", "stdout"], path).await?;
            // rustfmt also complains about formatting it cannot do; only parse errors count.
            out.lines().any(|l| l.starts_with("error")).then_some(out)
        }
        _ => None,
    }
}

/// Whether pyflakes can be imported here; asked once.
fn pyflakes() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| {
        crate::child_env::command("python3")
            .args(["-c", "import pyflakes"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// The Rust edition of the crate holding `path`, from the nearest Cargo.toml.
fn edition(path: &Path) -> String {
    for dir in path.ancestors().skip(1) {
        if let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml")) {
            let found = text.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == "edition").then(|| v.trim().trim_matches('"').to_string())
            });
            return found.unwrap_or_else(|| "2021".into());
        }
    }
    "2021".into()
}

/// Runs `program args… path` with a time limit; the error output when it fails.
async fn run(program: &str, args: &[&str], path: &Path) -> Option<String> {
    if !crate::doctor::on_path(program) {
        return None;
    }
    let child = crate::child_env::async_command(program)
        .args(args)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(5), child).await.ok()?.ok()?;
    if out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let text = if text.trim().is_empty() { String::from_utf8_lossy(&out.stdout) } else { text };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(12).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The note added to an edit's result when the file stopped parsing.
pub fn note(rel: &str, error: &str) -> String {
    format!("\n\nWarning: after this change {rel} does not parse. Fix it before anything else:\n{error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catches_broken_files_and_passes_good_ones() {
        let dir = tempfile::tempdir().unwrap();
        let w = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).unwrap();
            p
        };
        assert!(check(&w("ok.json", "{\"a\": 1}")).await.is_none());
        assert!(check(&w("bad.json", "{\"a\": 1,}")).await.unwrap().contains("invalid JSON"));
        assert!(check(&w("tsconfig.json", "{ // comment\n}")).await.is_none(), "JSON with comments is skipped");
        assert!(check(&w("bad.toml", "a = [1,")).await.unwrap().contains("invalid TOML"));
        assert!(check(&w("note.txt", "anything")).await.is_none());
        if crate::doctor::on_path("python3") {
            assert!(check(&w("ok.py", "def f():\n    return 1\n")).await.is_none());
            let err = check(&w("bad.py", "def f(:\n    return 1\n")).await.unwrap();
            assert!(err.contains("SyntaxError"), "{err}");
        }
        if crate::doctor::on_path("bash") {
            assert!(check(&w("bad.sh", "if true; then\n")).await.is_some());
        }
        if crate::doctor::on_path("rustfmt") {
            assert!(check(&w("ok.rs", "fn main() {}\n")).await.is_none());
            assert!(check(&w("bad.rs", "fn main() {\n")).await.is_some());
        }
    }
}
