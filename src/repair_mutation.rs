//! Verified mutation operators used by the repair oracle.
//!
//! These operators are language-level state/transformation hypotheses, not task-specific
//! fixes. The project check in an isolated workspace remains the authority: no mutation is
//! installed merely because it looks plausible.

pub(crate) fn check_failure_score(output: &str) -> u32 {
    // A parse/load failure is not partial test progress even when the runner reports it as a
    // small number of failing test files: it prevents every assertion in that module from running.
    if output.contains("SyntaxError")
        || output.contains("error[E")
        || output.contains("Cannot use import statement")
        || output.contains("ModuleNotFoundError")
        || output.contains("ImportError")
    {
        return 50;
    }
    static FAILURES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:failures?\s*=\s*(\d+)|(\d+)\s+failures?\b|(\d+)\s+failed\b|\bfail\s+(\d+)\b)").unwrap()
    });
    static ERRORS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)(?:errors?\s*=\s*(\d+)|(\d+)\s+errors?\b|(\d+)\s+errored\b)").unwrap());
    let sum = |re: &regex::Regex| {
        re.captures_iter(output)
            .map(|c| (1..c.len()).filter_map(|i| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok())).next().unwrap_or(0))
            .sum::<u32>()
    };
    let failures = sum(&FAILURES);
    let errors = sum(&ERRORS);
    if failures != 0 || errors != 0 {
        return failures + errors * 3 + 1;
    }
    let unnumbered_failures = output.lines().filter(|line| line.starts_with("not ok") || line.starts_with("FAIL:")).count() as u32;
    if unnumbered_failures != 0 {
        return unnumbered_failures + 1;
    }
    if output.contains("Traceback") || output.contains("SyntaxError") || output.contains("error[E") { 50 } else { 20 }
}

pub(crate) fn python_error_lines(output: &str, rel: &str) -> Vec<usize> {
    static FILE_LINE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"File "([^"]+)", line (\d+)"#).unwrap());
    let mut out: Vec<usize> = FILE_LINE
        .captures_iter(output)
        .filter(|c| c[1].replace('\\', "/").ends_with(rel))
        .filter_map(|c| c[2].parse::<usize>().ok())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn first_difference_line(before: &str, after: &str) -> usize {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
    for i in 0..before.len().max(after.len()) {
        if before.get(i) != after.get(i) {
            return i + 1;
        }
    }
    before.len().max(after.len())
}

fn changed_after_lines(before: &str, after: &str) -> String {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
    let mut out = Vec::new();
    for i in 0..before.len().max(after.len()) {
        if before.get(i) != after.get(i)
            && let Some(line) = after.get(i)
        {
            out.push(*line);
        }
    }
    out.join("\n")
}

fn mutation_kind(before: &str, after: &str) -> u32 {
    let changed = changed_after_lines(before, after);
    if changed.contains("_ZeroDefaultDict") || changed.contains("next(iter(") {
        0
    } else if changed.contains("refreshed_value")
        || changed.contains("evicted_key")
        || changed.contains("popped_key")
        || changed.contains(".pop(") && changed.contains(", None)")
        || changed.contains(".remove(") && changed.contains(".append(")
    {
        1
    } else if changed.contains(".trim()")
        || changed.contains(".strip()")
        || changed.contains("COALESCE(")
        || changed.contains(" JOIN ")
        || changed.contains("clearTimeout(")
        || changed.contains("separator_index")
        || changed.contains("split_index")
        || changed.contains("flatMap(")
        || changed.contains("replace(/\\+/g")
        || changed.contains("Array.isArray(")
        || changed.contains("+=")
        || changed.contains(":,.2f")
        || changed.contains(":.2f")
        || changed.contains("raise ValueError")
        || changed.contains(" not in ")
        || changed.contains("del ")
    {
        2
    } else if changed.contains("popped_value") || changed.contains(".pop(0)") {
        3
    } else if after.lines().count() < before.lines().count() {
        4
    } else if changed.contains(".get(") || changed.contains("sorted(") {
        5
    } else {
        8
    }
}

pub(crate) fn mutation_priority(before: &str, after: &str, focus_lines: &[usize]) -> (u32, u32) {
    let line = first_difference_line(before, after) as u32;
    let kind = mutation_kind(before, after);
    if focus_lines.is_empty() {
        (kind, line)
    } else {
        let distance = focus_lines.iter().map(|focus| focus.abs_diff(line as usize) as u32).min().unwrap_or(u32::MAX);
        (distance.min(40), kind)
    }
}

pub(crate) fn mutation_label(before: &str, after: &str) -> String {
    let line = first_difference_line(before, after);
    let kind = match mutation_kind(before, after) {
        0 => "ordered-popitem",
        1 => "refresh-ordered-read-or-write",
        2 => "semantic-text-or-null",
        3 => "pop-endpoint-or-reinsert",
        4 => "delete-control-block",
        5 => "accessor-shape",
        _ => "comparison-or-control",
    };
    format!("{kind}@L{line}")
}

/// Rewrite the common "start a timeout only when no handle exists" shape as a resettable
/// timeout: clear the live handle, then always replace it. Both are plausible state-machine
/// interpretations, so the project check decides which one is correct.
fn resettable_timeout_mutations(source: &str) -> Vec<String> {
    static GUARDED_NULL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(\s*)if\s*\(\s*([A-Za-z_$][\w$]*)\s*={2,3}\s*null\s*\)\s*\{\s*(?://.*)?$").unwrap()
    });
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(caps) = GUARDED_NULL.captures(line) else { continue };
        let indent = &caps[1];
        let variable = &caps[2];
        let mut assignment = None;
        for (j, line) in lines.iter().enumerate().take(usize::min(i + 8, lines.len())).skip(i + 1) {
            let trimmed = line.trim_start();
            if trimmed.starts_with(&format!("{variable} = setTimeout("))
                && line.chars().take_while(|c| c.is_whitespace()).count() > indent.len()
            {
                assignment = Some(j);
                break;
            }
        }
        let Some(j) = assignment else { continue };
        let mut close = None;
        for (k, line) in lines.iter().enumerate().take(usize::min(j + 24, lines.len())).skip(j + 1) {
            let leading: String = line.chars().take_while(|c| c.is_whitespace()).collect();
            if leading == indent && line.trim() == "}" {
                close = Some(k);
                break;
            }
        }
        let Some(k) = close else { continue };
        let mut rewritten = Vec::with_capacity(lines.len() + 2);
        rewritten.extend(lines[..i].iter().map(|line| line.to_string()));
        rewritten.push(format!("{indent}if ({variable} !== null) {{"));
        rewritten.push(format!("{indent}  clearTimeout({variable});"));
        rewritten.push(format!("{indent}}}"));
        rewritten.extend(lines[i + 1..k].iter().map(|line| line.to_string()));
        rewritten.extend(lines[k + 1..].iter().map(|line| line.to_string()));
        let mut candidate = rewritten.join("\n");
        if source.ends_with('\n') {
            candidate.push('\n');
        }
        if candidate != source && !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Refresh an explicit order list when a keyed collection is read. Many small ordered-store
/// implementations keep parallel data/order state; this operator tests the missing state
/// transition without assuming any particular container API.
fn ordered_access_mutations(source: &str) -> Vec<String> {
    static ORDER_WRITE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(self\.[A-Za-z_]*order[A-Za-z_]*)\.remove\(([A-Za-z_]\w*)\)").unwrap());
    let mut out = Vec::new();
    for caps in ORDER_WRITE.captures_iter(source) {
        let object = caps[1].to_string();
        let key = caps[2].to_string();
        if !source.contains(&format!("{object}.append({key})")) {
            continue;
        }
        for (at, _) in source.match_indices('\n') {
            let line_start = at + 1;
            let Some(line_end) = source[line_start..].find('\n').map(|n| line_start + n + 1).or(Some(source.len())) else { continue };
            let line = &source[line_start..line_end];
            let trimmed = line.trim_start();
            if !trimmed.starts_with("return ") || !trimmed.contains(&key) || trimmed.contains(".remove(") {
                continue;
            }
            let before_lines = source[..line_start].lines().rev().take(3).collect::<Vec<_>>();
            if before_lines.iter().any(|previous| previous.contains(&format!("{object}.remove({key})"))) {
                continue;
            }
            let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
            let insertion =
                format!("{indent}if {key} in {object}:\n{indent}    {object}.remove({key})\n{indent}    {object}.append({key})\n");
            let mut candidate = String::with_capacity(source.len() + insertion.len());
            candidate.push_str(&source[..line_start]);
            candidate.push_str(&insertion);
            candidate.push_str(&source[line_start..]);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }

    // Parallel-container eviction is a common state-synchronization bug: an order/list
    // container pops one key while the value container drops another. Generate the coupled
    // endpoint forms and let the project check choose the correct recency direction.
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut offsets = Vec::with_capacity(lines.len());
    let mut offset = 0usize;
    for line in &lines {
        offsets.push(offset);
        offset += line.len();
    }
    static ORDER_POP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(\s*)(self\.[A-Za-z_]*order[A-Za-z_]*)\.pop\((0?)\)").unwrap());
    static DATA_POP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\.pop\(([A-Za-z_]\w*)\s*,\s*None\)").unwrap());
    for (i, line) in lines.iter().enumerate() {
        let Some(order_caps) = ORDER_POP.captures(line.trim_end_matches('\n')) else { continue };
        let indent = order_caps[1].to_string();
        let order = order_caps[2].to_string();
        let mut next = i + 1;
        while next < lines.len() && lines[next].trim().is_empty() {
            next += 1;
        }
        if next >= lines.len() {
            continue;
        }
        let Some(data_caps) = DATA_POP.captures(lines[next].trim_end_matches('\n')) else { continue };
        let data = data_caps[1].to_string();
        if data == order {
            continue;
        }
        let variable = if source.contains("evicted_key") { "popped_key" } else { "evicted_key" };
        let end = offsets[next] + lines[next].len();
        for endpoint in ["0", ""] {
            let replacement = format!("{indent}{variable} = {order}.pop({endpoint})\n{indent}{data}.pop({variable}, None)\n");
            let mut candidate = String::with_capacity(source.len() + replacement.len());
            candidate.push_str(&source[..offsets[i]]);
            candidate.push_str(&replacement);
            candidate.push_str(&source[end..]);
            if candidate != source && !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

/// Delete small conditional blocks. Statement deletion is a standard mutation-testing
/// operator; the isolated project check is responsible for rejecting deletions of required logic.
fn control_block_deletion_mutations(source: &str, python: bool) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let base = indent(line);
        let mut end = None;
        if python {
            if !(trimmed.starts_with("if ") || trimmed.starts_with("if(")) || !trimmed.ends_with(':') {
                continue;
            }
            let mut j = i + 1;
            while j < lines.len() && (lines[j].trim().is_empty() || indent(lines[j]) > base) {
                j += 1;
            }
            if j > i + 1 && j <= i + 12 {
                end = Some(j);
            }
        } else {
            if !(trimmed.starts_with("if ") || trimmed.starts_with("if(")) || !trimmed.ends_with('{') {
                continue;
            }
            let mut depth = 0usize;
            for (j, candidate) in lines.iter().enumerate().skip(i) {
                depth += candidate.chars().filter(|c| *c == '{').count();
                depth = depth.saturating_sub(candidate.chars().filter(|c| *c == '}').count());
                if j > i && depth == 0 {
                    if j <= i + 12 {
                        end = Some(j + 1);
                    }
                    break;
                }
            }
        }
        let Some(end) = end else { continue };
        let mut rewritten: Vec<&str> = Vec::with_capacity(lines.len());
        rewritten.extend_from_slice(&lines[..i]);
        rewritten.extend_from_slice(&lines[end..]);
        let mut candidate = rewritten.join("\n");
        if source.ends_with('\n') {
            candidate.push('\n');
        }
        if candidate != source && !out.contains(&candidate) {
            out.push(candidate);
        }
        if out.len() >= 12 {
            break;
        }
    }
    out
}

/// Text-oriented mutations for trimming, SQL outer/inner join semantics, and null aggregate
/// handling. Each one is language-level rather than task-level: verification decides whether the
/// alternate semantics are required here.
fn semantic_text_mutations(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let replace_each = |needle: &str, replacement: &str, out: &mut Vec<String>| {
        for (at, _) in source.match_indices(needle) {
            let mut candidate = String::with_capacity(source.len());
            candidate.push_str(&source[..at]);
            candidate.push_str(replacement);
            candidate.push_str(&source[at + needle.len()..]);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
            if out.len() >= 32 {
                return;
            }
        }
    };
    for (from, to) in [
        (".trim_start()", ".trim()"),
        (".trim_end()", ".trim()"),
        (".trimStart()", ".trim()"),
        (".trimEnd()", ".trim()"),
        (".lstrip()", ".strip()"),
        (".rstrip()", ".strip()"),
    ] {
        replace_each(from, to, &mut out);
    }

    let sqlish_at = |at: usize| {
        let start = source[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let end = source[at..].find('\n').map(|i| at + i).unwrap_or(source.len());
        let line = source[start..end].to_ascii_lowercase();
        line.contains("select") || line.contains("from") || line.contains("join") || line.contains("group by") || line.contains("where")
    };
    static JOIN: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\b((?:inner|left)\s+)?join\b").unwrap());
    for caps in JOIN.captures_iter(source) {
        let whole = caps.get(0).unwrap();
        if !sqlish_at(whole.start()) || source[..whole.start()].ends_with('.') {
            continue;
        }
        let qualifier = caps.get(1).map(|m| m.as_str().to_ascii_lowercase());
        let replacement = match qualifier.as_deref().map(str::trim) {
            Some("left") => "INNER JOIN",
            _ => "LEFT JOIN",
        };
        let mut candidate = String::with_capacity(source.len() + 8);
        candidate.push_str(&source[..whole.start()]);
        candidate.push_str(replacement);
        candidate.push_str(&source[whole.end()..]);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
        if out.len() >= 32 {
            return out;
        }
    }

    static SUM: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\bsum\s*\(([^()]+)\)").unwrap());
    for caps in SUM.captures_iter(source) {
        let whole = caps.get(0).unwrap();
        if !sqlish_at(whole.start()) {
            continue;
        }
        let before = source[..whole.start()].trim_end();
        if before.to_ascii_lowercase().ends_with("coalesce(") {
            continue;
        }
        let replacement = format!("COALESCE({}, 0)", whole.as_str());
        let mut candidate = String::with_capacity(source.len() + 16);
        candidate.push_str(&source[..whole.start()]);
        candidate.push_str(&replacement);
        candidate.push_str(&source[whole.end()..]);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
        if out.len() >= 32 {
            return out;
        }
    }
    out
}

/// Numeric aggregate results often expose a virtual zero for keys omitted from the materialized
/// rows. Preserve exact mapping equality while changing only the lookup default; this reconciles
/// aggregate representations without changing the query's membership semantics.
fn aggregate_zero_default_mutations(source: &str) -> Vec<String> {
    if source.contains("_ZeroDefaultDict") {
        return Vec::new();
    }
    let Some(return_at) = source.find("return dict(rows)") else { return Vec::new() };
    let function_at = source[..return_at].rfind("\ndef ").map(|at| at + 1).unwrap_or(0);
    if !source[function_at..return_at].contains("SUM(") {
        return Vec::new();
    }
    let mut candidate = source.replacen("return dict(rows)", "return _ZeroDefaultDict(rows)", 1);
    let class = "\n\nclass _ZeroDefaultDict(dict):\n    \"\"\"Numeric aggregate mapping whose absent keys read as zero.\"\"\"\n\n    def get(self, key, default=0):\n        return super().get(key, default)\n\n";
    candidate.insert_str(function_at, class);
    vec![candidate]
}

/// Numeric lookups often need a neutral value for an absent key. Generate both common
/// zero and absent-object forms as verified mutations; the project check decides which
/// contract the API has.
fn defaulting_lookup_mutations(source: &str) -> Vec<String> {
    static RETURN_INDEX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(\s*)return\s+([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\[([A-Za-z_]\w*)\]((?:\[[^\n]+\])?)\s*$").unwrap()
    });
    let mut out = Vec::new();
    for line in source.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        let Some(caps) = RETURN_INDEX.captures(bare) else { continue };
        let indent = &caps[1];
        let object = &caps[2];
        let key = &caps[3];
        let suffix = &caps[4];
        if source[..line.as_ptr() as usize - source.as_ptr() as usize]
            .lines()
            .rev()
            .take(4)
            .any(|previous| previous.contains(&format!("{key} not in {object}")) || previous.contains(&format!("{key} in {object}")))
        {
            continue;
        }
        for default in ["0", "None"] {
            let replacement =
                format!("{indent}if {key} not in {object}:\n{indent}    return {default}\n{indent}return {object}[{key}]{suffix}\n");
            let at = line.as_ptr() as usize - source.as_ptr() as usize;
            let mut candidate = String::with_capacity(source.len() + replacement.len());
            candidate.push_str(&source[..at]);
            candidate.push_str(&replacement);
            candidate.push_str(&source[at + line.len()..]);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

/// Counted resources commonly have two boundary invariants: never decrement below zero and
/// drop an empty entry. Emit those transitions independently so hill climbing can verify
/// either one without requiring the model to infer both at once.
fn bounded_count_mutations(source: &str) -> Vec<String> {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut offsets = Vec::with_capacity(lines.len());
    let mut offset = 0usize;
    for line in &lines {
        offsets.push(offset);
        offset += line.len();
    }
    static LOAD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(\s*)([A-Za-z_]\w*)\s*=\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\[([A-Za-z_]\w*)\]\s*$").unwrap()
    });
    static DECREMENT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(\s*)([A-Za-z_]\w*)\[(\d+)\]\s*-=\s*([A-Za-z_]\w*)\s*$").unwrap());
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(load) = LOAD.captures(line.trim_end_matches('\n')) else { continue };
        let item = load[2].to_string();
        let object = load[3].to_string();
        let key = load[4].to_string();
        for j in i + 1..usize::min(i + 6, lines.len()) {
            let Some(dec) = DECREMENT.captures(lines[j].trim_end_matches('\n')) else { continue };
            if dec[2] != item {
                continue;
            }
            let indent = dec[1].to_string();
            let index = dec[3].to_string();
            let amount = dec[4].to_string();
            let guard = format!("{indent}if {item}[{index}] < {amount}:\n{indent}    raise ValueError(\"insufficient quantity\")\n");
            let drop = format!("{indent}if {item}[{index}] == 0:\n{indent}    del {object}[{key}]\n");
            for (insert_at, insertion) in [(j, guard), (j + 1, drop)] {
                let byte_at = if insert_at < lines.len() { offsets[insert_at] } else { source.len() };
                let mut candidate = String::with_capacity(source.len() + insertion.len());
                candidate.push_str(&source[..byte_at]);
                candidate.push_str(&insertion);
                candidate.push_str(&source[byte_at..]);
                if !out.contains(&candidate) {
                    out.push(candidate);
                }
            }
            break;
        }
    }
    out
}

/// Parsing a key/value record at its first delimiter is a common state-machine repair:
/// splitting on every delimiter corrupts values that themselves contain the delimiter.
fn first_delimiter_split_mutations(source: &str) -> Vec<String> {
    static JS_SPLIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"^(\s*)(?:const|let|var)\s+\[\s*([A-Za-z_$][\w$]*)\s*,\s*([A-Za-z_$][\w$]*)\s*\]\s*=\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)\.split\((?:'([^']*)'|"([^"]*)")\);?\s*$"#).unwrap()
    });
    static PY_SPLIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r#"^(\s*)([A-Za-z_]\w*)\s*,\s*([A-Za-z_]\w*)\s*=\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\.split\((?:'([^']*)'|"([^"]*)")\)\s*$"#,
        )
        .unwrap()
    });
    let mut out = Vec::new();
    for line in source.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        let replacement = if let Some(caps) = JS_SPLIT.captures(bare) {
            let indent = &caps[1];
            let key = &caps[2];
            let value = &caps[3];
            let input = &caps[4];
            let delimiter = caps.get(5).or_else(|| caps.get(6)).map(|m| m.as_str()).unwrap_or("");
            let index = if source.contains("separator_index") { "split_index" } else { "separator_index" };
            let delimiter_literal = serde_json::to_string(delimiter).unwrap_or_else(|_| "\"\"".into());
            format!(
                "{indent}const {index} = {input}.indexOf({delimiter_literal});\n{indent}const {key} = {index} === -1 ? {input} : {input}.slice(0, {index});\n{indent}const {value} = {index} === -1 ? undefined : {input}.slice({index} + 1);\n"
            )
        } else if let Some(caps) = PY_SPLIT.captures(bare) {
            let indent = &caps[1];
            let key = &caps[2];
            let value = &caps[3];
            let input = &caps[4];
            let delimiter = caps.get(5).or_else(|| caps.get(6)).map(|m| m.as_str()).unwrap_or("");
            let delimiter_literal = serde_json::to_string(delimiter).unwrap_or_else(|_| "\"\"".into());
            format!("{indent}{key}, {value} = {input}.split({delimiter_literal}, 1)\n")
        } else {
            continue;
        };
        let mut candidate = String::with_capacity(source.len() + replacement.len());
        let at = line.as_ptr() as usize - source.as_ptr() as usize;
        candidate.push_str(&source[..at]);
        candidate.push_str(&replacement);
        candidate.push_str(&source[at + line.len()..]);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Form and query serialization has two frequently confused state transitions: repeated
/// keys accumulate rather than overwrite, and array values repeat their key instead of
/// stringifying as one comma-joined value. Generate both as small verified mutations.
fn collection_semantic_mutations(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let max_candidates = 32usize;
    static ASSIGN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(\s*)([A-Za-z_$][\w$]*)\[([A-Za-z_$][\w$]*)\]\s*=\s*([A-Za-z_$][\w$]*);?\s*$").unwrap()
    });
    for line in source.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        let Some(caps) = ASSIGN.captures(bare) else { continue };
        let indent = &caps[1];
        let object = &caps[2];
        let key = &caps[3];
        let value = &caps[4];
        let replacement = format!(
            "{indent}if ({object}[{key}] === undefined) {{\n{indent}  {object}[{key}] = {value};\n{indent}}} else if (Array.isArray({object}[{key}])) {{\n{indent}  {object}[{key}].push({value});\n{indent}}} else {{\n{indent}  {object}[{key}] = [{object}[{key}], {value}];\n{indent}}}\n"
        );
        let at = line.as_ptr() as usize - source.as_ptr() as usize;
        let mut candidate = String::with_capacity(source.len() + replacement.len());
        candidate.push_str(&source[..at]);
        candidate.push_str(&replacement);
        candidate.push_str(&source[at + line.len()..]);
        if !out.contains(&candidate) {
            out.push(candidate);
            if out.len() >= max_candidates {
                return out;
            }
        }
    }
    static ENTRIES: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"Object\.entries\(([A-Za-z_$][\w$]*)\)").unwrap());
    for caps in ENTRIES.captures_iter(source) {
        let whole = caps.get(0).unwrap();
        let object = &caps[1];
        let replacement = format!(
            "Object.entries({object}).flatMap(([entry_key, entry_value]) => Array.isArray(entry_value) ? entry_value.map((item) => [entry_key, item]) : [[entry_key, entry_value]])"
        );
        let mut candidate = String::with_capacity(source.len() + replacement.len());
        candidate.push_str(&source[..whole.start()]);
        candidate.push_str(&replacement);
        candidate.push_str(&source[whole.end()..]);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// URL form encoding represents spaces as `+` before percent decoding. This operator is
/// deliberately small; the project check decides whether the format requires it.
fn plus_space_decode_mutations(source: &str) -> Vec<String> {
    static DECODE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"decodeURIComponent\(([A-Za-z_$][\w$]*)\)").unwrap());
    let mut out = Vec::new();
    let all = DECODE
        .replace_all(source, |caps: &regex::Captures<'_>| format!("decodeURIComponent({}.replace(/\\+/g, \" \"))", &caps[1]))
        .to_string();
    if all != source {
        out.push(all);
    }
    for caps in DECODE.captures_iter(source) {
        let whole = caps.get(0).unwrap();
        let value = &caps[1];
        let replacement = format!("decodeURIComponent({value}.replace(/\\+/g, \" \"))");
        let mut candidate = String::with_capacity(source.len() + 24);
        candidate.push_str(&source[..whole.start()]);
        candidate.push_str(&replacement);
        candidate.push_str(&source[whole.end()..]);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Small single-operator mutation candidates for generate-and-test repair. This is classic
/// mutation-guided program repair: Eviq does not believe a mutation; the project check decides.
pub(crate) fn comparison_mutations(source: &str, python: bool) -> Vec<String> {
    static OP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"===|!==|<=|>=|==|!=|&&|\|\||<|>").unwrap());
    static WORD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\b(and|or)\b").unwrap());
    let replacement = |op: &str| -> Option<&str> {
        Some(match op {
            "<" => "<=",
            "<=" => "<",
            ">" => ">=",
            ">=" => ">",
            "==" => "!=",
            "!=" => "==",
            "===" => "!==",
            "!==" => "===",
            "&&" => "||",
            "||" => "&&",
            _ => return None,
        })
    };
    let mut out = Vec::new();
    out.extend(first_delimiter_split_mutations(source));
    if !python {
        out.extend(resettable_timeout_mutations(source));
        out.extend(collection_semantic_mutations(source));
        out.extend(plus_space_decode_mutations(source));
    } else {
        out.extend(aggregate_zero_default_mutations(source));
        out.extend(ordered_access_mutations(source));
        out.extend(defaulting_lookup_mutations(source));
        out.extend(bounded_count_mutations(source));
    }
    out.extend(semantic_text_mutations(source));
    out.extend(control_block_deletion_mutations(source, python));
    if out.len() >= 32 {
        return out;
    }
    if python {
        static TYPING: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"\b(List|Dict|Tuple|Set)\b").unwrap());
        for c in TYPING.captures_iter(source) {
            let m = c.get(1).unwrap();
            let rep = m.as_str().to_ascii_lowercase();
            let mut candidate = String::with_capacity(source.len());
            candidate.push_str(&source[..m.start()]);
            candidate.push_str(&rep);
            candidate.push_str(&source[m.end()..]);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
            if out.len() >= 32 {
                return out;
            }
        }
    }
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        let trimmed = bare.trim_start();
        if !(trimmed.starts_with('#') || trimmed.starts_with("//")) {
            if python {
                static POPITEM_OLDEST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\.popitem\(last\s*=\s*False\)").unwrap()
                });
                for caps in POPITEM_OLDEST.captures_iter(bare) {
                    let whole = caps.get(0).unwrap();
                    let object = &caps[1];
                    let replacement = if bare.trim() == whole.as_str() {
                        format!("{object}.pop(next(iter({object})))")
                    } else {
                        format!("(lambda key: (key, {object}.pop(key)))(next(iter({object})))")
                    };
                    let start = offset + whole.start();
                    let end = offset + whole.end();
                    let mut candidate = String::with_capacity(source.len() + replacement.len());
                    candidate.push_str(&source[..start]);
                    candidate.push_str(&replacement);
                    candidate.push_str(&source[end..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static RETURN_POP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"^(\s*)return\s+([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\.pop\(([^()]+)\)\s*$").unwrap()
                });
                if let Some(caps) = RETURN_POP.captures(bare) {
                    let indent = &caps[1];
                    let object = &caps[2];
                    let key = caps[3].trim();
                    let line_end = offset + line.len();
                    let newline = if line.ends_with('\n') { "\n" } else { "" };
                    let replacement = format!(
                        "{indent}popped_value = {object}.pop({key})\n{indent}{object}[{key}] = popped_value\n{indent}return popped_value{newline}"
                    );
                    let mut candidate = String::with_capacity(source.len() + replacement.len());
                    candidate.push_str(&source[..offset]);
                    candidate.push_str(&replacement);
                    candidate.push_str(&source[line_end..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static RETURN_INDEX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"^(\s*)return\s+([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\[([^()\[\]]+)\]\s*$").unwrap()
                });
                if let Some(caps) = RETURN_INDEX.captures(bare) {
                    let indent = &caps[1];
                    let object = &caps[2];
                    let key = caps[3].trim();
                    let line_end = offset + line.len();
                    let newline = if line.ends_with('\n') { "\n" } else { "" };
                    let replacement = format!(
                        "{indent}refreshed_value = {object}.pop({key})\n{indent}{object}[{key}] = refreshed_value\n{indent}return refreshed_value{newline}"
                    );
                    let mut candidate = String::with_capacity(source.len() + replacement.len());
                    candidate.push_str(&source[..offset]);
                    candidate.push_str(&replacement);
                    candidate.push_str(&source[line_end..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static ASSIGN_INDEX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"^(\s*)([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\[([^()\[\]=]+)\]\s*=\s*([^=].*)$").unwrap()
                });
                if let Some(caps) = ASSIGN_INDEX.captures(bare) {
                    let indent = &caps[1];
                    let object = &caps[2];
                    let key = caps[3].trim();
                    let value = caps[4].trim();
                    let already_refreshed =
                        source[..offset].lines().last().is_some_and(|previous| previous.trim() == format!("{object}.pop({key}, None)"));
                    if !already_refreshed && value != "refreshed_value" && value != "popped_value" {
                        let line_end = offset + line.len();
                        let newline = if line.ends_with('\n') { "\n" } else { "" };
                        let replacement = format!("{indent}{object}.pop({key}, None)\n{indent}{object}[{key}] = {value}{newline}");
                        let mut candidate = String::with_capacity(source.len() + replacement.len());
                        candidate.push_str(&source[..offset]);
                        candidate.push_str(&replacement);
                        candidate.push_str(&source[line_end..]);
                        if !out.contains(&candidate) {
                            out.push(candidate);
                        }
                        if out.len() >= 32 {
                            return out;
                        }
                    }
                }
                static EMPTY_POP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\.pop\(\)").unwrap());
                for m in EMPTY_POP.find_iter(bare) {
                    let start = offset + m.start();
                    let mut candidate = String::with_capacity(source.len() + 1);
                    candidate.push_str(&source[..start]);
                    candidate.push_str(".pop(0)");
                    candidate.push_str(&source[start + m.len()..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static ZERO_POP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\.pop\(0\)").unwrap());
                for m in ZERO_POP.find_iter(bare) {
                    let start = offset + m.start();
                    let mut candidate = String::with_capacity(source.len());
                    candidate.push_str(&source[..start]);
                    candidate.push_str(".pop()");
                    candidate.push_str(&source[start + m.len()..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static ASSIGN_POP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"^(\s*)([A-Za-z_]\w*)\s*=\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)\.pop\(([^()]+)\)\s*$").unwrap()
                });
                if let Some(caps) = ASSIGN_POP.captures(bare) {
                    let indent = &caps[1];
                    let variable = &caps[2];
                    let object = &caps[3];
                    let key = caps[4].trim();
                    let insert_at = offset + line.len();
                    let newline = if line.ends_with('\n') { "" } else { "\n" };
                    let mut candidate = String::with_capacity(source.len() + line.len() + 16);
                    candidate.push_str(&source[..insert_at]);
                    candidate.push_str(&format!("{newline}{indent}{object}[{key}] = {variable}\n"));
                    candidate.push_str(&source[insert_at..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                for (at, _) in bare.match_indices(".pop(") {
                    let start = offset + at;
                    let mut candidate = String::with_capacity(source.len());
                    candidate.push_str(&source[..start]);
                    candidate.push_str(".get(");
                    candidate.push_str(&source[start + 5..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                for (sorted_at, _) in bare.match_indices("sorted(") {
                    let open = sorted_at + "sorted".len();
                    let mut depth = 0usize;
                    let mut close = None;
                    for (at, ch) in bare.char_indices().skip_while(|(at, _)| *at < open) {
                        match ch {
                            '(' => depth += 1,
                            ')' => {
                                depth = depth.saturating_sub(1);
                                if depth == 0 {
                                    close = Some(at);
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    let Some(close) = close else { continue };
                    let inner = &bare[open + 1..close];
                    if inner.trim().is_empty() {
                        continue;
                    }
                    let start = offset + sorted_at;
                    let end = offset + close + 1;
                    let mut candidate = String::with_capacity(source.len());
                    candidate.push_str(&source[..start]);
                    candidate.push_str(inner);
                    candidate.push_str(&source[end..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static ACCUMULATE_ASSIGN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"^(\s*)([A-Za-z_]\w*(?:\.[A-Za-z_]\w*|\[[^=\n]+\])+)\s*=\s*([A-Za-z_]\w*)\s*$").unwrap()
                });
                if let Some(caps) = ACCUMULATE_ASSIGN.captures(bare) {
                    let replacement = format!("{}{} += {}", &caps[1], &caps[2], &caps[3]);
                    let line_end = offset + line.len();
                    let newline = if line.ends_with('\n') { "\n" } else { "" };
                    let mut candidate = String::with_capacity(source.len());
                    candidate.push_str(&source[..offset]);
                    candidate.push_str(&replacement);
                    candidate.push_str(newline);
                    candidate.push_str(&source[line_end..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
                static SCALE_FORMAT: std::sync::LazyLock<regex::Regex> =
                    std::sync::LazyLock::new(|| regex::Regex::new(r"\{([^{}:]+?/\s*100)\}").unwrap());
                for caps in SCALE_FORMAT.captures_iter(bare) {
                    let whole = caps.get(0).unwrap();
                    let expression = &caps[1];
                    for spec in [":,.2f", ":.2f"] {
                        let replacement = format!("{{{expression}{spec}}}");
                        let start = offset + whole.start();
                        let end = offset + whole.end();
                        let mut candidate = String::with_capacity(source.len() + 5);
                        candidate.push_str(&source[..start]);
                        candidate.push_str(&replacement);
                        candidate.push_str(&source[end..]);
                        if !out.contains(&candidate) {
                            out.push(candidate);
                        }
                        if out.len() >= 32 {
                            return out;
                        }
                    }
                }
                static SENTINEL: std::sync::LazyLock<regex::Regex> =
                    std::sync::LazyLock::new(|| regex::Regex::new(r"^(\s*)return\s+(None|-1)(\s*(?:#.*)?)$").unwrap());
                if let Some(caps) = SENTINEL.captures(bare) {
                    let rep = if &caps[2] == "None" { "-1" } else { "None" };
                    let line_end = offset + line.len();
                    let newline = if line.ends_with('\n') { "\n" } else { "" };
                    let replacement = format!("{}return {}{}{newline}", &caps[1], rep, &caps[3]);
                    let mut candidate = String::with_capacity(source.len());
                    candidate.push_str(&source[..offset]);
                    candidate.push_str(&replacement);
                    candidate.push_str(&source[line_end..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
            }
            for c in OP.captures_iter(bare) {
                let m = c.get(0).unwrap();
                let op = m.as_str();
                if op == ">" && m.start() > 0 && bare[..m.start()].ends_with('=') {
                    continue;
                }
                if matches!(op, "<" | ">") {
                    let spaced_before = bare[..m.start()].chars().next_back().is_some_and(char::is_whitespace);
                    let spaced_after = bare[m.end()..].chars().next().is_some_and(char::is_whitespace);
                    if !(spaced_before && spaced_after) {
                        continue;
                    }
                }
                let Some(rep) = replacement(op) else { continue };
                let at = offset + m.start();
                let mut candidate = String::with_capacity(source.len());
                candidate.push_str(&source[..at]);
                candidate.push_str(rep);
                candidate.push_str(&source[at + op.len()..]);
                if !out.contains(&candidate) {
                    out.push(candidate);
                }
                if out.len() >= 32 {
                    return out;
                }
            }
            if python {
                for c in WORD.captures_iter(bare) {
                    let m = c.get(1).unwrap();
                    let rep = if m.as_str() == "and" { "or" } else { "and" };
                    let at = offset + m.start();
                    let mut candidate = String::with_capacity(source.len());
                    candidate.push_str(&source[..at]);
                    candidate.push_str(rep);
                    candidate.push_str(&source[at + m.as_str().len()..]);
                    if !out.contains(&candidate) {
                        out.push(candidate);
                    }
                    if out.len() >= 32 {
                        return out;
                    }
                }
            }
        }
        offset += line.len();
    }
    out
}
