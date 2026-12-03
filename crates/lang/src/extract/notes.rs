use super::*;

const MARKERS: &[&str] = &["TODO", "FIXME", "XXX", "HACK", "BUG", "NOTE", "SAFETY"];

// counts only where an author would actually write one: a whole word that opens the comment or
// follows whitespace, punctuated with a colon
fn has_marker(body: &str) -> bool {
    let is_marker = |start: usize, end: usize| {
        if !MARKERS.contains(&body[start..end].to_ascii_uppercase().as_str()) {
            return false;
        }
        let opens = match body[..start].chars().next_back() {
            Some(c) => c.is_whitespace(),
            None => true,
        };
        // step over an owner group, `TODO(alice):`, before looking for the colon
        let tail = &body[end..];
        let tail = match tail.strip_prefix('(') {
            Some(rest) => match rest.find(')') {
                Some(close) => &rest[close + 1..],
                None => return false,
            },
            None => tail,
        };
        opens && tail.starts_with(':')
    };
    let mut word: Option<usize> = None;
    for (i, c) in body.char_indices() {
        match (c.is_ascii_alphanumeric(), word) {
            (true, None) => word = Some(i),
            (false, Some(start)) => {
                if is_marker(start, i) {
                    return true;
                }
                word = None;
            }
            _ => {}
        }
    }
    word.is_some_and(|start| is_marker(start, body.len()))
}

pub(super) fn maybe_note(node: Node, ctx: &mut Ctx) {
    let raw = text(node, ctx.src);
    let body = strip_comment(raw);
    if !has_marker(&body) {
        return;
    }
    let one = oneline(&body);
    if one.is_empty() {
        return;
    }
    ctx.notes.push(Note {
        line: pos(node).0,
        text: truncate(&one, 160),
    });
}
