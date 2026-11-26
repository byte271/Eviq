//! Markdown to styled lines. Rendering is a pure function of the text, so a streaming reply can be
//! re-rendered after every delta: unclosed markers print as typed, an unclosed fence is code.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::text::{hard_wrap, width, wrap};
use super::theme::{BULLET, GUTTER, Palette};

pub fn render(src: &str, cols: usize, p: &Palette) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0;
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Line<'static>>| {
        if !para.is_empty() {
            let text = para.join(" ");
            out.extend(wrap(&inline(&text, Style::new(), p), cols, &[], &[]));
            para.clear();
        }
    };
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if let Some(fence) = fence(t) {
            flush(&mut para, &mut out);
            let lang = t[fence.len()..].trim();
            out.push(Line::from(Span::styled(if lang.is_empty() { "╭─".to_string() } else { format!("╭─ {lang}") }, p.faint())));
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with(fence) {
                let gutter = [Span::styled(format!("{GUTTER} "), p.faint())];
                out.extend(hard_wrap(lines[i], p.fg(p.code), cols, &gutter, &gutter));
                i += 1;
            }
            if i < lines.len() {
                out.push(Line::from(Span::styled("╰─", p.faint())));
            }
            i += 1;
            continue;
        }
        if t.is_empty() {
            flush(&mut para, &mut out);
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::default());
            }
            i += 1;
            continue;
        }
        if let Some((level, title)) = heading(t) {
            flush(&mut para, &mut out);
            let style = if level <= 2 { p.bold(p.accent) } else { Style::new().add_modifier(Modifier::BOLD) };
            out.extend(wrap(&inline(title, style, p), cols, &[], &[]));
            i += 1;
            continue;
        }
        if is_rule(t) {
            flush(&mut para, &mut out);
            out.push(Line::from(Span::styled("─".repeat(cols.min(60)), p.faint())));
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix('>') {
            flush(&mut para, &mut out);
            let gutter = [Span::styled("▎ ", p.faint())];
            let style = p.muted().add_modifier(Modifier::ITALIC);
            out.extend(wrap(&inline(rest.trim_start(), style, p), cols, &gutter, &gutter));
            i += 1;
            continue;
        }
        if let Some((marker, body)) = item(t) {
            flush(&mut para, &mut out);
            let pad = " ".repeat(indent.min(12));
            let (marker, body) = match body.strip_prefix("[ ] ").or_else(|| (body == "[ ]").then_some("")) {
                Some(b) => ("○".to_string(), b),
                None => match body.strip_prefix("[x] ").or_else(|| body.strip_prefix("[X] ")) {
                    Some(b) => ("✓".to_string(), b),
                    None => (marker, body),
                },
            };
            let first = [Span::raw(pad.clone()), Span::styled(format!("{marker} "), p.muted())];
            let rest = [Span::raw(" ".repeat(pad.len() + width(&marker) + 1))];
            // Lines that continue the item without a marker belong to it.
            let mut text = body.to_string();
            while i + 1 < lines.len() {
                let next = lines[i + 1];
                let nt = next.trim_start();
                if nt.is_empty() || item(nt).is_some() || fence(nt).is_some() || heading(nt).is_some() || next.len() - nt.len() < 2 {
                    break;
                }
                text.push(' ');
                text.push_str(nt);
                i += 1;
            }
            out.extend(wrap(&inline(&text, Style::new(), p), cols, &first, &rest));
            i += 1;
            continue;
        }
        if t.starts_with('|') && i + 1 < lines.len() && is_table_rule(lines[i + 1]) {
            flush(&mut para, &mut out);
            let mut rows = vec![cells(t)];
            i += 2;
            while i < lines.len() && lines[i].trim_start().starts_with('|') {
                rows.push(cells(lines[i].trim()));
                i += 1;
            }
            out.extend(table(&rows, cols, p));
            continue;
        }
        para.push(t);
        i += 1;
    }
    flush(&mut para, &mut out);
    while out.last().is_some_and(|l| l.spans.is_empty()) {
        out.pop();
    }
    out
}

fn fence(t: &str) -> Option<&'static str> {
    if t.starts_with("```") {
        Some("```")
    } else if t.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn heading(t: &str) -> Option<(usize, &str)> {
    let level = t.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &t[level..];
    (rest.is_empty() || rest.starts_with(' ')).then(|| (level, rest.trim().trim_end_matches('#').trim_end()))
}

fn is_rule(t: &str) -> bool {
    let t: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_'))
}

/// `- x`, `* x`, `+ x` or `12. x` → (marker, rest).
fn item(t: &str) -> Option<(String, &str)> {
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(m) {
            return Some((BULLET.to_string(), rest));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits) {
        let rest = &t[digits..];
        if let Some(body) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{}.", &t[..digits]), body));
        }
    }
    None
}

fn is_table_rule(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn cells(row: &str) -> Vec<String> {
    let row = row.trim().trim_start_matches('|').trim_end_matches('|');
    row.split('|').map(|c| c.trim().to_string()).collect()
}

fn table(rows: &[Vec<String>], cols: usize, p: &Palette) -> Vec<Line<'static>> {
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![0; n];
    for r in rows {
        for (k, c) in r.iter().enumerate() {
            widths[k] = widths[k].max(width(&bare(c)));
        }
    }
    let total: usize = widths.iter().sum::<usize>() + 3 * n.saturating_sub(1);
    if total > cols {
        // Too wide to align: one cell per line under its header.
        let mut out = Vec::new();
        for r in &rows[1..] {
            for (k, c) in r.iter().enumerate() {
                let head = rows[0].get(k).map_or(String::new(), |h| bare(h));
                let first = [Span::styled(format!("{head}: "), p.muted())];
                out.extend(wrap(&inline(c, Style::new(), p), cols, &first, &[Span::raw("  ")]));
            }
            out.push(Line::default());
        }
        out.pop();
        return out;
    }
    let mut out = Vec::new();
    for (j, r) in rows.iter().enumerate() {
        let mut spans = Vec::new();
        for (k, w) in widths.iter().enumerate() {
            if k > 0 {
                spans.push(Span::styled(" │ ", p.faint()));
            }
            let c = r.get(k).map_or("", String::as_str);
            let base = if j == 0 { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() };
            let cell = inline(c, base, p);
            let used: usize = cell.iter().map(|s| width(&s.content)).sum();
            spans.extend(cell);
            spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
        }
        out.push(Line::from(spans));
        if j == 0 {
            let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            out.push(Line::from(Span::styled(rule.join("─┼─"), p.faint())));
        }
    }
    out
}

/// The text of inline Markdown without its markers, for measuring.
fn bare(s: &str) -> String {
    inline(s, Style::new(), &Palette::plain()).iter().map(|s| s.content.as_ref()).collect()
}

/// Inline Markdown: `code`, **bold**, *italic*, ~~strike~~, [links](url). A marker without its
/// closing partner is literal text.
pub fn inline(s: &str, base: Style, p: &Palette) -> Vec<Span<'static>> {
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let (mut bold, mut italic, mut strike) = (false, false, false);
    let style = |bold: bool, italic: bool, strike: bool| {
        let mut st = base;
        if bold {
            st = st.add_modifier(Modifier::BOLD);
        }
        if italic {
            st = st.add_modifier(Modifier::ITALIC);
        }
        if strike {
            st = st.add_modifier(Modifier::CROSSED_OUT);
        }
        st
    };
    let emit = |out: &mut Vec<Span<'static>>, buf: &mut String, st: Style| {
        if !buf.is_empty() {
            out.push(Span::styled(std::mem::take(buf), st));
        }
    };
    let find = |from: usize, pat: &[char]| (from..chars.len().saturating_sub(pat.len() - 1)).find(|&k| chars[k..k + pat.len()] == *pat);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = if i == 0 { ' ' } else { chars[i - 1] };
        let next = chars.get(i + 1).copied().unwrap_or(' ');
        if c == '\\' && next.is_ascii_punctuation() {
            buf.push(next);
            i += 2;
            continue;
        }
        if c == '`' {
            let run = chars[i..].iter().take_while(|&&c| c == '`').count();
            let fence: Vec<char> = vec!['`'; run];
            if let Some(end) = find(i + run, &fence) {
                emit(&mut out, &mut buf, style(bold, italic, strike));
                let code: String = chars[i + run..end].iter().collect();
                out.push(Span::styled(code.trim().to_string(), p.fg(p.code)));
                i = end + run;
                continue;
            }
            buf.extend(&chars[i..i + run]);
            i += run;
            continue;
        }
        let pair = |m: char| c == m && next == m;
        if pair('*') || pair('_') || pair('~') {
            let m = [c, c];
            let on = match c {
                '*' | '_' => bold,
                _ => strike,
            };
            let opens = !on && !chars.get(i + 2).is_none_or(|c| c.is_whitespace()) && find(i + 2, &m).is_some();
            if on || opens {
                emit(&mut out, &mut buf, style(bold, italic, strike));
                match c {
                    '*' | '_' => bold = !bold,
                    _ => strike = !strike,
                }
            } else {
                // An unmatched pair is literal; it never opens italics.
                buf.push(c);
                buf.push(c);
            }
            i += 2;
            continue;
        }
        if c == '*' || c == '_' {
            // `_` emphasizes only at word edges, so snake_case stays intact.
            let closes = italic && !prev.is_whitespace() && (c == '*' || !next.is_alphanumeric());
            let opens = !italic
                && !next.is_whitespace()
                && (c == '*' || !prev.is_alphanumeric())
                && (i + 1..chars.len()).any(|k| {
                    chars[k] == c && !chars[k - 1].is_whitespace() && (c == '*' || chars.get(k + 1).is_none_or(|n| !n.is_alphanumeric()))
                });
            if closes || opens {
                emit(&mut out, &mut buf, style(bold, italic, strike));
                italic = !italic;
                i += 1;
                continue;
            }
        }
        if c == '['
            && let Some(close) = find(i + 1, &[']', '('])
            && let Some(end) = find(close + 2, &[')'])
        {
            emit(&mut out, &mut buf, style(bold, italic, strike));
            let label: String = chars[i + 1..close].iter().collect();
            let url: String = chars[close + 2..end].iter().collect();
            out.push(Span::styled(label.clone(), style(bold, italic, strike).fg(p.accent).add_modifier(Modifier::UNDERLINED)));
            if url != label && !url.is_empty() {
                out.push(Span::styled(format!(" ({url})"), p.faint()));
            }
            i = end + 1;
            continue;
        }
        buf.push(c);
        i += 1;
    }
    emit(&mut out, &mut buf, style(bold, italic, strike));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    #[test]
    fn blocks_render_without_markers() {
        let p = Palette::plain();
        let src = "# Title\n\nSome **bold** and `code`.\n\n- one\n- [x] two\n\n```rust\nfn main() {}\n```\n> quoted\n\n---";
        let out = text(&render(src, 40, &p));
        assert_eq!(out[0], "Title");
        assert_eq!(out[2], "Some bold and code.");
        assert_eq!(out[4], "• one");
        assert_eq!(out[5], "✓ two");
        assert_eq!(out[7], "╭─ rust");
        assert_eq!(out[8], "│ fn main() {}");
        assert_eq!(out[9], "╰─");
        assert_eq!(out[10], "▎ quoted");
        assert!(out[12].starts_with("───"));
    }

    #[test]
    fn unclosed_markers_stay_literal() {
        let p = Palette::plain();
        let flat = |s: &str| inline(s, Style::new(), &p).iter().map(|s| s.content.to_string()).collect::<String>();
        assert_eq!(flat("2*3 and snake_case_name"), "2*3 and snake_case_name");
        assert_eq!(flat("**open"), "**open");
        assert_eq!(flat("a `tick"), "a `tick");
        assert_eq!(flat("*it* and _em_"), "it and em");
        assert_eq!(flat("[docs](https://x.dev)"), "docs (https://x.dev)");
        let open = render("```\nlet a = 1;", 40, &p);
        assert_eq!(text(&open), ["╭─", "│ let a = 1;"], "a fence still streaming is code");
    }

    #[test]
    fn tables_align_or_stack() {
        let p = Palette::plain();
        let src = "| Name | Size |\n|---|---|\n| a.rs | 10 |\n| main.rs | 200 |";
        let out = text(&render(src, 40, &p));
        assert_eq!(out[0], "Name    │ Size");
        assert_eq!(out[2], "a.rs    │ 10  ");
        let narrow = text(&render(src, 8, &p));
        assert!(narrow.iter().any(|l| l.starts_with("Name:")), "{narrow:?}");
    }
}
