use super::{BEAT_CAP, PROMPT_CAP};

// blocks the harness injects around the user's own words
// ccc:skip
fn strip_injected(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let tags = [
        ("<system-reminder>", "</system-reminder>"),
        ("<ide_selection>", "</ide_selection>"),
        ("<ide_opened_file>", "</ide_opened_file>"),
        ("<local-command-stdout>", "</local-command-stdout>"),
    ];
    'outer: loop {
        let next = tags
            .iter()
            .filter_map(|(open, close)| rest.find(open).map(|i| (i, *open, *close)))
            .min_by_key(|(i, _, _)| *i);
        match next {
            Some((i, open, close)) => {
                out.push_str(&rest[..i]);
                let after = &rest[i + open.len()..];
                match after.find(close) {
                    Some(j) => rest = &after[j + close.len()..],
                    // unterminated: drop the remainder rather than echo it
                    None => break 'outer,
                }
            }
            None => {
                out.push_str(rest);
                break 'outer;
            }
        }
    }
    out
}

// condense a request to something a report can carry
pub(super) fn condense(text: &str) -> String {
    let cleaned = strip_injected(text);
    let mut flat = String::new();
    for line in cleaned.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if !flat.is_empty() {
            flat.push(' ');
        }
        flat.push_str(t);
        if flat.chars().count() > PROMPT_CAP {
            break;
        }
    }
    truncate(&flat, PROMPT_CAP)
}

// ccc:skip
pub(super) fn truncate(s: &str, cap: usize) -> String {
    if s.chars().count() <= cap {
        return s.to_string();
    }
    let head: String = s.chars().take(cap).collect();
    format!("{}…", head.trim_end())
}

// what an agent said, as prose a subtitle can carry - markdown marks and code blocks out, lines run together
pub fn said(text: &str) -> String {
    let mut flat = String::new();
    let mut fenced = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let t = t.trim_start_matches('#').trim_start_matches(['-', '*', '>']).trim();
        if fenced || t.is_empty() {
            continue;
        }
        if !flat.is_empty() {
            flat.push(' ');
        }
        flat.push_str(t);
    }
    truncate(&flat.replace("**", "").replace("__", ""), BEAT_CAP)
}
