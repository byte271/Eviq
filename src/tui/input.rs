//! The message editor: multi-line text with a cursor, word motions, kill commands and history.

use unicode_width::UnicodeWidthChar;

#[derive(Default)]
pub struct Input {
    pub text: String,
    /// Byte offset of the cursor, always on a char boundary.
    pub cursor: usize,
    history: Vec<String>,
    /// Position while walking history; `None` when editing a fresh draft.
    walk: Option<usize>,
    draft: String,
}

impl Input {
    pub fn with_history(history: Vec<String>) -> Self {
        Self { history, ..Self::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
        self.walk = None;
    }

    pub fn take(&mut self) -> String {
        self.walk = None;
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub fn remember(&mut self, line: &str) {
        if line.trim().is_empty() || self.history.last().is_some_and(|l| l == line) {
            return;
        }
        self.history.push(line.to_string());
        let len = self.history.len();
        if len > 1000 {
            self.history.drain(..len - 1000);
        }
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn insert(&mut self, s: &str) {
        let s = Self::plain_paste(s);
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    /// Paste from a browser or editor: drop ANSI and OSC controls, turn RTF into text, and
    /// normalize newlines. The characters that remain are what the user meant to insert.
    pub fn plain_paste(s: &str) -> String {
        let s = if s.contains("{\\rtf") { Self::rtf_text(s) } else { s.to_string() };
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                match chars.peek().copied() {
                    Some('[') => {
                        chars.next();
                        while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
                    }
                    Some(']') => {
                        chars.next();
                        while chars.next().is_some_and(|c| c != '\u{7}') {}
                    }
                    _ => {}
                }
                continue;
            }
            if c == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
                continue;
            }
            if c != '\0' {
                out.push(c);
            }
        }
        out
    }

    fn rtf_text(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                let Some(n) = chars.peek().copied() else { break };
                if n == '\'' {
                    chars.next();
                    let hex: String = chars.by_ref().take(2).collect();
                    if let Ok(b) = u8::from_str_radix(&hex, 16) {
                        out.push(b as char);
                    }
                    continue;
                }
                if n == '\\' || n == '{' || n == '}' {
                    out.push(n);
                    chars.next();
                    continue;
                }
                while chars.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                    chars.next();
                }
                if chars.peek() == Some(&' ') {
                    chars.next();
                } else if chars.peek() == Some(&'-') || chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                    if chars.peek() == Some(&'-') {
                        chars.next();
                    }
                    while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                        chars.next();
                    }
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                }
                continue;
            }
            if c != '{' && c != '}' {
                out.push(c);
            }
        }
        out
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(k, _)| k)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    pub fn left(&mut self) {
        self.cursor = self.prev(self.cursor);
    }

    pub fn right(&mut self) {
        self.cursor = self.next(self.cursor);
    }

    fn word_start(&self) -> usize {
        let mut i = self.cursor;
        while i > 0 && self.text[..i].ends_with(char::is_whitespace) {
            i = self.prev(i);
        }
        while i > 0 && !self.text[..i].ends_with(char::is_whitespace) {
            i = self.prev(i);
        }
        i
    }

    fn word_end(&self) -> usize {
        let mut i = self.cursor;
        while i < self.text.len() && self.text[i..].starts_with(char::is_whitespace) {
            i = self.next(i);
        }
        while i < self.text.len() && !self.text[i..].starts_with(char::is_whitespace) {
            i = self.next(i);
        }
        i
    }

    pub fn word_left(&mut self) {
        self.cursor = self.word_start();
    }

    pub fn word_right(&mut self) {
        self.cursor = self.word_end();
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map_or(self.text.len(), |i| self.cursor + i)
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            let p = self.prev(self.cursor);
            self.text.replace_range(p..self.cursor, "");
            self.cursor = p;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            let n = self.next(self.cursor);
            self.text.replace_range(self.cursor..n, "");
        }
    }

    pub fn kill_word(&mut self) {
        let s = self.word_start();
        self.text.replace_range(s..self.cursor, "");
        self.cursor = s;
    }

    pub fn kill_to_start(&mut self) {
        let s = self.line_start();
        if s == self.cursor && s > 0 {
            self.backspace();
            return;
        }
        self.text.replace_range(s..self.cursor, "");
        self.cursor = s;
    }

    pub fn kill_to_end(&mut self) {
        let e = self.line_end();
        if e == self.cursor && e < self.text.len() {
            self.delete();
            return;
        }
        self.text.replace_range(self.cursor..e, "");
    }

    pub fn on_first_line(&self) -> bool {
        !self.text[..self.cursor].contains('\n')
    }

    pub fn on_last_line(&self) -> bool {
        !self.text[self.cursor..].contains('\n')
    }

    /// Moves to the same column on the line above or below; false at the edge.
    pub fn vertical(&mut self, down: bool) -> bool {
        let col = self.text[self.line_start()..self.cursor].chars().count();
        let target = if down {
            if self.on_last_line() {
                return false;
            }
            self.line_end() + 1
        } else {
            if self.on_first_line() {
                return false;
            }
            self.text[..self.line_start() - 1].rfind('\n').map_or(0, |i| i + 1)
        };
        let line_end = self.text[target..].find('\n').map_or(self.text.len(), |i| target + i);
        let mut i = target;
        for _ in 0..col {
            if i >= line_end {
                break;
            }
            i = self.next(i);
        }
        self.cursor = i;
        true
    }

    /// Steps through earlier messages; the unsent draft comes back at the end.
    pub fn recall(&mut self, older: bool) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let next = match (self.walk, older) {
            (None, true) => {
                self.draft = self.text.clone();
                Some(self.history.len() - 1)
            }
            (None, false) => return false,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) if i + 1 < self.history.len() => Some(i + 1),
            (Some(_), false) => None,
        };
        self.walk = next;
        self.text = match next {
            Some(i) => self.history[i].clone(),
            None => std::mem::take(&mut self.draft),
        };
        self.cursor = self.text.len();
        true
    }

    /// The token under the cursor when it starts with `@` or is a leading `/command`.
    pub fn token(&self) -> Option<(usize, &str)> {
        let start = self.text[..self.cursor].rfind(char::is_whitespace).map_or(0, |i| i + 1);
        let tok = &self.text[start..self.cursor];
        if tok.starts_with('@') || (start == 0 && tok.starts_with('/')) { Some((start, tok)) } else { None }
    }

    pub fn replace_token(&mut self, start: usize, with: &str) {
        self.text.replace_range(start..self.cursor, with);
        self.cursor = start + with.len();
    }

    /// Lays the text out in rows of at most `cols` columns; returns the rows and the cursor's
    /// (row, column).
    pub fn layout(&self, cols: usize) -> (Vec<String>, (usize, usize)) {
        let cols = cols.max(2);
        let mut rows = vec![String::new()];
        let mut w = 0;
        let mut at = (0, 0);
        for (i, c) in self.text.char_indices() {
            if i == self.cursor {
                at = (rows.len() - 1, w);
            }
            if c == '\n' {
                rows.push(String::new());
                w = 0;
                continue;
            }
            let cw = c.width().unwrap_or(0);
            if w + cw > cols {
                rows.push(String::new());
                w = 0;
                if i == self.cursor {
                    at = (rows.len() - 1, 0);
                }
            }
            rows.last_mut().expect("one row").push(c);
            w += cw;
        }
        if self.cursor >= self.text.len() {
            if w >= cols {
                rows.push(String::new());
                w = 0;
            }
            at = (rows.len() - 1, w);
        }
        (rows, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_words_and_lines() {
        let mut i = Input::default();
        i.insert("fix the bug");
        i.word_left();
        i.kill_word();
        assert_eq!(i.text, "fix bug");
        i.end();
        i.insert("\nsecond line");
        assert!(i.vertical(false));
        assert!(i.on_first_line());
        i.home();
        i.kill_to_end();
        assert_eq!(i.text, "\nsecond line");
        i.set("日本語");
        i.backspace();
        assert_eq!(i.text, "日本");
    }

    #[test]
    fn history_returns_the_draft() {
        let mut i = Input::with_history(vec!["one".into(), "two".into()]);
        i.insert("draft");
        assert!(i.recall(true));
        assert_eq!(i.text, "two");
        assert!(i.recall(true));
        assert_eq!(i.text, "one");
        assert!(i.recall(false));
        assert!(i.recall(false));
        assert_eq!(i.text, "draft");
    }

    #[test]
    fn paste_drops_controls_and_rich_text() {
        let mut i = Input::default();
        i.insert("a\r\nb\u{1b}[31mred\u{1b}[0m\0");
        assert_eq!(i.text, "a\nbred");
        i.set("");
        i.insert("{\\rtf1 hello \\b world}");
        assert_eq!(i.text, "hello world");
    }

    #[test]
    fn layout_wraps_and_places_the_cursor() {
        let mut i = Input::default();
        i.insert("abcdef");
        let (rows, at) = i.layout(4);
        assert_eq!(rows, ["abcd", "ef"]);
        assert_eq!(at, (1, 2));
        i.set("ab\ncd");
        i.cursor = 1;
        assert_eq!(i.layout(10).1, (0, 1));
        i.set("@src/ma");
        assert_eq!(i.token(), Some((0, "@src/ma")));
    }
}
