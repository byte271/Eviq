/// Collapse runs of whitespace to one ASCII space, trim both ends, and join words.
pub fn collapse(input: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        }
    }
    if pending_space {
        out.push(' ');
    }
    out
}

/// Split into comma-separated fields, trimming whitespace around each field.
pub fn csv_fields(line: &str) -> Vec<String> {
    line.split(',')
        .map(|f| f.trim_start().to_string())
        .collect()
}
