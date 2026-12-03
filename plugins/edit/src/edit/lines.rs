use super::QUOTE_CAP;

// line arithmetic

pub(super) fn line_start(src: &str, byte: usize) -> usize {
    src[..byte].rfind('\n').map_or(0, |i| i + 1)
}

// the byte after the newline that ends the line `byte` is on, or the end of the text
pub(super) fn line_end(src: &str, byte: usize) -> usize {
    src[byte..].find('\n').map_or(src.len(), |i| byte + i + 1)
}

pub(super) fn row_start(src: &str, row: usize) -> usize {
    if row == 0 {
        return 0;
    }
    src.match_indices('\n').nth(row - 1).map_or(src.len(), |(i, _)| i + 1)
}

pub(super) fn starts_line(src: &str, byte: usize) -> bool {
    src[line_start(src, byte)..byte].trim().is_empty()
}

pub(super) fn indent_at(src: &str, byte: usize) -> String {
    src[line_start(src, byte)..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn row_text(src: &str, row: usize) -> &str {
    let s = row_start(src, row);
    let e = line_end(src, s);
    src[s..e].trim_end_matches(['\n', '\r'])
}

// one source line quoted for a listed row
pub(super) fn quote(src: &str, line: usize) -> String {
    let t = row_text(src, line.saturating_sub(1)).trim();
    if t.chars().count() > QUOTE_CAP {
        format!("{}…", t.chars().take(QUOTE_CAP).collect::<String>())
    } else {
        t.to_string()
    }
}

// the bytes a removal takes out - whole lines when the node owns them, else the node and the separator after it
pub(super) fn removal(src: &str, start: usize, end: usize) -> (usize, usize) {
    let eol = src[end..].find('\n').map_or(src.len(), |i| end + i);
    let tail = src[end..eol].trim();
    if starts_line(src, start) && matches!(tail, "" | "," | ";") {
        let a = line_start(src, start);
        let mut b = (eol + 1).min(src.len());
        // close the gap rather than leave two blank lines where the node was
        let blank_before = a == 0 || src[line_start(src, a - 1)..a].trim().is_empty();
        let next = &src[b..line_end(src, b)];
        if blank_before && b < src.len() && next.trim().is_empty() {
            b = line_end(src, b);
        }
        return (a, b);
    }
    let rest = &src[end..];
    let ws = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let mut b = end;
    if rest[ws..].starts_with([',', ';']) {
        b = end + ws + 1;
        let after = &src[b..];
        b += after.len() - after.trim_start_matches([' ', '\t']).len();
    }
    (start, b)
}

// `text` laid at `indent` unless it brings its own
pub(super) fn reindent(text: &str, indent: &str) -> String {
    let body = text.replace("\r\n", "\n");
    let body = body.trim_end_matches('\n');
    let own = body
        .lines()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.starts_with([' ', '\t']));
    if own || indent.is_empty() {
        return body.to_string();
    }
    body.lines()
        .map(|l| if l.trim().is_empty() { String::new() } else { format!("{indent}{l}") })
        .collect::<Vec<_>>()
        .join("\n")
}

// new text in the line endings the file already uses
pub(super) fn in_style(file: &str, text: String) -> String {
    if file.contains("\r\n") {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    }
}

// one byte range of a file and what replaces it
pub(super) type Splice = (usize, usize, String);

// `edits` applied to `text` - they must not overlap
pub(super) fn splice(rel: &str, text: &str, edits: &mut Vec<Splice>) -> Result<String, String> {
    edits.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    edits.dedup();
    for w in edits.windows(2) {
        if w[1].0 < w[0].1 {
            return Err(format!("two edits overlap in {rel} - stage them separately"));
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (s, e, r) in edits.iter() {
        out.push_str(&text[at..*s]);
        out.push_str(r);
        at = *e;
    }
    out.push_str(&text[at..]);
    Ok(out)
}
