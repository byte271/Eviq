//! Which shell commands only read the workspace. Commands this module approves run without asking in
//! `guarded` mode, so it is deliberately conservative: a command qualifies only when every program
//! in it is on a known list, none of its arguments writes files or runs other programs, and no
//! argument names a path outside the workspace. Anything it cannot parse or does not know counts
//! as a possible write.

/// True when every part of `cmd` is a command known to only read.
pub fn is_read_only(cmd: &str) -> bool {
    let Some(segments) = segments(cmd, false) else { return false };
    !segments.is_empty() && segments.iter().all(|(_, words)| segment_reads(words))
}

pub(crate) fn command_words(cmd: &str) -> Option<Vec<Vec<String>>> {
    segments(cmd, true)?
        .into_iter()
        .map(|(_, words)| {
            if words.iter().find(|word| !word.text.contains('=')).is_some_and(|word| word.dynamic) {
                return None;
            }
            Some(words.into_iter().map(|word| word.text).collect())
        })
        .collect()
}

pub(crate) fn command_segments(cmd: &str) -> Option<Vec<&str>> {
    segments(cmd, false).map(|segments| segments.into_iter().map(|(source, _)| source).collect())
}

/// One shell word after quote removal. `dynamic` marks words whose value depends on expansion
/// (`$VAR`, globs are fine), which can hide a flag.
#[derive(Debug, Clone, PartialEq)]
struct Word {
    text: String,
    dynamic: bool,
}

/// Splits `cmd` into simple commands at `;`, `&&`, `||`, `|` and newlines, with quotes removed.
/// `None` when the command uses anything that could run code or write outside its arguments:
/// command or process substitution, backgrounding, heredocs, unterminated quotes, environment
/// prefixes, or output redirection anywhere but `/dev/null`.
fn segments(cmd: &str, allow_output: bool) -> Option<Vec<(&str, Vec<Word>)>> {
    let (offsets, chars): (Vec<_>, Vec<_>) = cmd.char_indices().unzip();
    let mut out: Vec<Vec<Word>> = vec![Vec::new()];
    let mut sources = Vec::new();
    let mut start = 0;
    let mut comment = None;
    let mut word = String::new();
    let mut in_word = false;
    let mut dynamic = false;
    let mut redirect: Option<char> = None;
    let mut i = 0;

    let end_word =
        |out: &mut [Vec<Word>], word: &mut String, in_word: &mut bool, dynamic: &mut bool, redirect: &mut Option<char>| -> Option<()> {
            if !*in_word {
                return Some(());
            }
            let w = Word { text: std::mem::take(word), dynamic: std::mem::take(dynamic) };
            *in_word = false;
            match redirect.take() {
                Some('>') if allow_output || (w.text == "/dev/null" && !w.dynamic) => {}
                Some('>') => return None,
                Some(_) => {}
                None => out.last_mut().unwrap().push(w),
            }
            Some(())
        };

    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            ' ' | '\t' => end_word(&mut out, &mut word, &mut in_word, &mut dynamic, &mut redirect)?,
            '\n' | ';' => {
                end_word(&mut out, &mut word, &mut in_word, &mut dynamic, &mut redirect)?;
                if redirect.is_some() {
                    return None;
                }
                sources.push(cmd[start..comment.take().unwrap_or(offsets[i])].trim());
                start = offsets[i] + 1;
                out.push(Vec::new());
            }
            '|' | '&' => {
                end_word(&mut out, &mut word, &mut in_word, &mut dynamic, &mut redirect)?;
                if c == '&' && next != Some('&') {
                    return None;
                }
                if redirect.is_some() {
                    return None;
                }
                sources.push(cmd[start..offsets[i]].trim());
                if next == Some(c) {
                    i += 1;
                }
                start = offsets[i] + 1;
                out.push(Vec::new());
            }
            '>' | '<' => {
                // A word made only of digits right before `>` names a file descriptor (`2>`).
                let fd = in_word && !word.is_empty() && word.chars().all(|d| d.is_ascii_digit());
                if fd {
                    word.clear();
                    in_word = false;
                } else {
                    end_word(&mut out, &mut word, &mut in_word, &mut dynamic, &mut redirect)?;
                }
                if redirect.is_some() || matches!(next, Some('(')) || (c == '<' && next == Some('<')) {
                    return None;
                }
                if c == '>' && next == Some('>') {
                    i += 1;
                }
                if c == '>' && chars.get(i + 1) == Some(&'&') {
                    // `2>&1`, `>&2`: duplicates a descriptor, writes no file.
                    i += 2;
                    while chars.get(i).is_some_and(|d| d.is_ascii_digit()) {
                        i += 1;
                    }
                    continue;
                }
                redirect = Some(c);
            }
            '\'' => {
                in_word = true;
                let close = chars[i + 1..].iter().position(|&q| q == '\'')?;
                word.extend(&chars[i + 1..i + 1 + close]);
                i += close + 1;
            }
            '"' => {
                in_word = true;
                i += 1;
                loop {
                    let d = *chars.get(i)?;
                    match d {
                        '"' => break,
                        '`' => return None,
                        '$' if chars.get(i + 1) == Some(&'(') => return None,
                        '$' => {
                            dynamic = true;
                            word.push('$');
                        }
                        '\\' if matches!(chars.get(i + 1), Some('"' | '\\' | '$' | '`')) => {
                            word.push(chars[i + 1]);
                            i += 1;
                        }
                        _ => word.push(d),
                    }
                    i += 1;
                }
            }
            '\\' => {
                in_word = true;
                match next {
                    Some('\n') => {}
                    Some(n) => word.push(n),
                    None => return None,
                }
                i += 1;
            }
            '`' => return None,
            '$' if matches!(next, Some('\'' | '"')) => return None,
            '$' if next == Some('(') => return None,
            '$' => {
                in_word = true;
                dynamic = true;
                word.push('$');
            }
            '#' if !in_word => {
                comment = Some(offsets[i]);
                while chars.get(i + 1).is_some_and(|&next| next != '\n') {
                    i += 1;
                }
            }
            '(' | ')' | '{' | '}' if !in_word => return None,
            _ => {
                in_word = true;
                word.push(c);
            }
        }
        i += 1;
    }
    end_word(&mut out, &mut word, &mut in_word, &mut dynamic, &mut redirect)?;
    if redirect.is_some() {
        return None;
    }
    sources.push(cmd[start..comment.unwrap_or(cmd.len())].trim());
    Some(sources.into_iter().zip(out).filter(|(_, words)| !words.is_empty()).collect())
}

/// A short-option cluster (`-nro`) that contains `letter`.
fn short_has(w: &str, letter: char) -> bool {
    w.len() > 1 && w.starts_with('-') && !w.starts_with("--") && w[1..].contains(letter)
}

/// A long option `name` given alone or as `name=value`.
fn long_is(w: &str, name: &str) -> bool {
    w == name || w.strip_prefix(name).is_some_and(|rest| rest.starts_with('='))
}

fn segment_reads(words: &[Word]) -> bool {
    let Some((first, rest)) = words.split_first() else { return true };
    if first.dynamic || first.text.contains('=') {
        return false;
    }
    let args: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
    // Expansions can hide a flag, and absolute, home or parent paths leave the workspace; reads
    // there ask like the `read` tool does.
    let outside = |a: &str| {
        let v = a.split_once('=').map_or(a, |(_, v)| v);
        v.starts_with('/') || v.starts_with('~') || v == ".." || v.starts_with("../") || v.contains("/../") || v.ends_with("/..")
    };
    if rest.iter().any(|w| w.dynamic) || args.iter().any(|a| outside(a)) {
        return false;
    }
    match first.text.as_str() {
        "ls" | "pwd" | "wc" | "stat" | "du" | "df" | "which" | "basename" | "dirname" | "realpath" | "readlink" | "nl" | "tr"
        | "column" | "cut" | "true" | "false" | "uname" | "echo" | "printf" | "head" | "tail" | "cat" | "diff" | "cmp" | "comm"
        | "grep" | "egrep" | "fgrep" | "jq" | "id" | "whoami" | "test" | "[" | "ps" | "nproc" | "uptime" | "free" | "md5sum"
        | "sha1sum" | "sha256sum" | "shasum" | "od" | "hexdump" | "strings" | "cd" | "sleep" => true,
        "hostname" => args.is_empty(),
        "file" => !args.iter().any(|a| short_has(a, 'C') || long_is(a, "--compile")),
        "date" => !args.iter().any(|a| short_has(a, 's') || long_is(a, "--set")),
        "sort" => !args.iter().any(|a| short_has(a, 'o') || long_is(a, "--output") || long_is(a, "--compress-program")),
        // `uniq IN OUT` writes OUT.
        "uniq" => args.iter().filter(|a| !a.starts_with('-') && !a.chars().all(|c| c.is_ascii_digit())).count() <= 1,
        "tree" => !args.iter().any(|a| short_has(a, 'o') || long_is(a, "--output")),
        // `--pre CMD` runs CMD on every file searched.
        "rg" => !args.iter().any(|a| long_is(a, "--pre") || a.starts_with("--pre=")),
        "fd" | "fdfind" => {
            !args.iter().any(|a| short_has(a, 'x') || short_has(a, 'X') || long_is(a, "--exec") || long_is(a, "--exec-batch"))
        }
        "find" => !args
            .iter()
            .any(|a| matches!(*a, "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete" | "-fprint" | "-fprint0" | "-fprintf" | "-fls")),
        "git" => git_reads(&args),
        _ => false,
    }
}

fn git_reads(args: &[&str]) -> bool {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        match *a {
            "--no-pager" | "-P" => i += 1,
            "-C" => i += 2,
            _ if a.starts_with('-') => return false,
            _ => break,
        }
    }
    let Some(sub) = args.get(i) else { return false };
    let rest = &args[i + 1..];
    let writes =
        rest.iter().any(|a| long_is(a, "--output") || long_is(a, "--ext-diff") || long_is(a, "--open-files-in-pager") || short_has(a, 'O'));
    if writes {
        return false;
    }
    match *sub {
        "status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "ls-tree" | "blame" | "describe" | "shortlog" | "grep"
        | "rev-list" | "reflog" => !(*sub == "reflog" && rest.first().is_some_and(|a| !a.starts_with('-') && *a != "show")),
        "cat-file" => !rest.iter().any(|a| matches!(*a, "--textconv" | "--filters")),
        "branch" => rest.iter().all(|w| matches!(*w, "-a" | "-v" | "-vv" | "-r" | "--list" | "--show-current")),
        "remote" => rest.iter().all(|w| *w == "-v"),
        "tag" => rest.is_empty() || matches!(rest.first(), Some(&"-l" | &"--list")),
        "config" => matches!(rest.first(), Some(&"--get" | &"--get-all" | &"--list" | &"-l")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_reads_are_read_only() {
        for ok in [
            "ls -la",
            "git status && git diff --stat",
            "grep -rn foo src | head -20",
            "cd src && cat a.rs",
            "find . -name '*.rs'",
            "rg -n 'fn main' src 2>/dev/null",
            "echo done",
            "git -C sub log --oneline -5",
            "cat \"a b.txt\" | wc -l",
            "sort -n data.txt | uniq -c",
            "echo 'a;b' && echo \"x|y\"",
            "ls 2>&1 | head",
            "tail -n 5 < log.txt",
            "sleep 1; echo done",
        ] {
            assert!(is_read_only(ok), "{ok}");
        }
    }

    #[test]
    fn writes_and_code_execution_are_not() {
        for bad in [
            "rm -rf x",
            "echo hi > f",
            "echo hi >> f",
            "find . -delete",
            "find . -fls out.txt",
            "git push",
            "cat $(which x)",
            "cat `which x`",
            "echo \"$(id)\"",
            "ls & rm x",
            "sed -i s/a/b/ f",
            "git branch -D x",
            "env",
            "rg --pre ./x.sh foo",
            "rg --pre=./x.sh foo",
            "rg \"--pre\" ./x.sh foo",
            "rg '--pre=./x.sh' foo",
            "rg --p\\re ./x.sh foo",
            "sort -o out.txt in.txt",
            "sort -nro out.txt in.txt",
            "sort --output=out.txt in.txt",
            "git diff --output=/tmp/x",
            "git log --output /tmp/x",
            "git -c core.pager=evil log",
            "git grep -O foo",
            "git diff --ext-diff",
            "tree -o out.txt",
            "uniq a.txt b.txt",
            "fd -x rm",
            "date -s 2020-01-01",
            "GIT_EXTERNAL_DIFF=evil git diff",
            "X=--pre=./x; rg $X foo",
            "rg $FLAGS foo",
            "cat ~/.ssh/id_rsa",
            "cat $HOME/.bashrc",
            "ls /etc",
            "cat ../secret.txt",
            "grep -r token /home",
            "grep --file=/etc/passwd x",
            "cd .. && ls",
            "cat <(id)",
            "cat <<EOF\nx\nEOF",
            "echo 'unterminated",
            "(cd /; rm -rf x)",
            "{ ls; }",
            "hostname evil",
            "git tag v1",
            "git config user.name x",
            "git reflog expire --all",
        ] {
            assert!(!is_read_only(bad), "{bad}");
        }
    }

    #[test]
    fn comments_end_the_command() {
        assert!(is_read_only("ls # rm -rf /"));
        assert!(!is_read_only("rm -rf x # ls"));
    }
}
