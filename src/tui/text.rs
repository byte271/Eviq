//! Measuring and wrapping styled text. Prose wraps at spaces with a hanging indent; CJK text may
//! break between any two characters; a word longer than the line is split.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn width(s: &str) -> usize {
    s.width()
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// Cuts `s` to at most `max` columns, ending in `…` when anything was cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// Appends text to a line, merging it into the last span when the style matches.
fn push(line: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if let Some(last) = line.last_mut()
        && last.style == style
    {
        last.content.to_mut().push_str(text);
        return;
    }
    line.push(Span::styled(text.to_string(), style));
}

enum Word {
    Space(Style),
    Text(Vec<(String, Style)>, usize),
}

fn words(spans: &[Span<'static>]) -> Vec<Word> {
    let mut out = Vec::new();
    let mut cur: Vec<(String, Style)> = Vec::new();
    let mut cur_w = 0;
    let flush = |out: &mut Vec<Word>, cur: &mut Vec<(String, Style)>, cur_w: &mut usize| {
        if !cur.is_empty() {
            out.push(Word::Text(std::mem::take(cur), std::mem::take(cur_w)));
        }
    };
    for span in spans {
        for c in span.content.chars() {
            if c.is_whitespace() {
                flush(&mut out, &mut cur, &mut cur_w);
                out.push(Word::Space(span.style));
                continue;
            }
            let cw = c.width().unwrap_or(0);
            if cw >= 2 {
                flush(&mut out, &mut cur, &mut cur_w);
                out.push(Word::Text(vec![(c.to_string(), span.style)], cw));
                continue;
            }
            match cur.last_mut() {
                Some((text, style)) if *style == span.style => text.push(c),
                _ => cur.push((c.to_string(), span.style)),
            }
            cur_w += cw;
        }
    }
    flush(&mut out, &mut cur, &mut cur_w);
    out
}

/// Word-wraps `spans` to `width` columns. The first line starts with `first`, later ones with
/// `rest`.
pub fn wrap(spans: &[Span<'static>], width: usize, first: &[Span<'static>], rest: &[Span<'static>]) -> Vec<Line<'static>> {
    let rest_w = spans_width(rest);
    let width = width.max(rest_w + 4).max(spans_width(first) + 4);
    let mut lines = Vec::new();
    let mut cur: Vec<Span<'static>> = first.to_vec();
    let mut col = spans_width(first);
    let mut start = col;
    let mut space: Option<Style> = None;
    for word in words(spans) {
        match word {
            Word::Space(style) => {
                if col > start {
                    space = Some(style);
                }
            }
            Word::Text(parts, w) => {
                let gap = usize::from(space.is_some());
                if col + gap + w > width && col > start && rest_w + w <= width {
                    lines.push(Line::from(std::mem::replace(&mut cur, rest.to_vec())));
                    col = rest_w;
                    start = rest_w;
                    space = None;
                }
                if let Some(style) = space.take() {
                    push(&mut cur, " ", style);
                    col += 1;
                }
                for (text, style) in parts {
                    for c in text.chars() {
                        let cw = c.width().unwrap_or(0);
                        if col + cw > width && col > start {
                            lines.push(Line::from(std::mem::replace(&mut cur, rest.to_vec())));
                            col = rest_w;
                            start = rest_w;
                        }
                        let mut buf = [0u8; 4];
                        push(&mut cur, c.encode_utf8(&mut buf), style);
                        col += cw;
                    }
                }
            }
        }
    }
    lines.push(Line::from(cur));
    lines
}

/// Splits one line of code or command output at `width` columns, keeping every character.
pub fn hard_wrap(text: &str, style: Style, width: usize, first: &[Span<'static>], rest: &[Span<'static>]) -> Vec<Line<'static>> {
    let width = width.max(spans_width(rest) + 4).max(spans_width(first) + 4);
    let mut lines = Vec::new();
    let mut cur: Vec<Span<'static>> = first.to_vec();
    let mut col = spans_width(first);
    let mut start = col;
    for c in text.chars() {
        let c = if c == '\t' { ' ' } else { c };
        let cw = c.width().unwrap_or(0);
        if col + cw > width && col > start {
            lines.push(Line::from(std::mem::replace(&mut cur, rest.to_vec())));
            col = spans_width(rest);
            start = col;
        }
        let mut buf = [0u8; 4];
        push(&mut cur, c.encode_utf8(&mut buf), style);
        col += cw;
    }
    lines.push(Line::from(cur));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    #[test]
    fn wraps_at_spaces_with_a_hanging_indent() {
        let text = [Span::raw("the quick brown fox jumps over the lazy dog")];
        let out = plain(&wrap(&text, 20, &[Span::raw("• ")], &[Span::raw("  ")]));
        assert_eq!(out, ["• the quick brown", "  fox jumps over the", "  lazy dog"]);
        assert!(out.iter().all(|l| width(l) <= 20));
    }

    #[test]
    fn cjk_breaks_between_characters_and_long_words_split() {
        let out = plain(&wrap(&[Span::raw("修复日期范围的边界问题并运行测试")], 12, &[], &[]));
        assert!(out.iter().all(|l| width(l) <= 12), "{out:?}");
        assert_eq!(out.concat(), "修复日期范围的边界问题并运行测试");
        let out = plain(&wrap(&[Span::raw("see https://example.com/a/very/long/path ok")], 16, &[], &[]));
        assert!(out.iter().all(|l| width(l) <= 16), "{out:?}");
        assert_eq!(out.concat().replace(' ', ""), "seehttps://example.com/a/very/long/pathok");
    }

    #[test]
    fn hard_wrap_keeps_every_character() {
        let out = plain(&hard_wrap("abcdefghij", Style::new(), 6, &[Span::raw("| ")], &[Span::raw("| ")]));
        assert_eq!(out, ["| abcd", "| efgh", "| ij"]);
        assert_eq!(truncate("abcdefgh", 5), "abcd…");
    }
}
