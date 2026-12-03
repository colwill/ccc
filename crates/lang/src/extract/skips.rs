use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

// `--ignore-skip`: every `ccc:skip` reads as an ordinary comment and the code
// it marks is mapped like the rest. One switch for the process, set before the
// first parse, so every command, every rescan and every edit agree on it.
static IGNORE_SKIP: AtomicBool = AtomicBool::new(false);

pub fn ignore_skips(on: bool) {
    IGNORE_SKIP.store(on, Ordering::Relaxed);
}

pub fn skips_ignored() -> bool {
    IGNORE_SKIP.load(Ordering::Relaxed)
}

// the prefix every ccc directive written in a comment opens with
const DIRECTIVE_PREFIX: &str = "ccc:";

// record each `ccc:skip` line of a comment in any syntax, trailing prose allowed (`// ccc:skip why`).
// Every mention here is quoted, which is what keeps this comment from being one.
pub(super) fn maybe_skips(node: Node, ctx: &mut Ctx) {
    let raw = text(node, ctx.src);
    if !raw.contains(DIRECTIVE_PREFIX) {
        return;
    }
    let start = pos(node).0;
    let body = strip_comment(raw);
    for (offset, line) in body.lines().enumerate() {
        if is_skip_directive(line) {
            ctx.skips.push(start + offset);
        }
    }
}

// Where a `ccc:` directive starts on a comment line: opening the comment or after whitespace, never inside
// backticks - so a URL is prose, and a comment quoting `ccc:skip` does not withdraw the code it describes.
fn directive_at(line: &str) -> Option<usize> {
    line.match_indices(DIRECTIVE_PREFIX).map(|(at, _)| at).find(|&at| {
        let before = &line[..at];
        before.chars().next_back().map_or(true, char::is_whitespace) && before.matches('`').count() % 2 == 0
    })
}

fn is_skip_directive(line: &str) -> bool {
    let Some(at) = directive_at(line) else {
        return false;
    };
    let rest = &line[at + DIRECTIVE_PREFIX.len()..];
    rest.split_whitespace()
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("skip"))
}

// Resolve every `ccc:skip` the walk collected; `false` when the whole file is withdrawn. In or directly
// above a function (no blank line between) it withdraws that function; at the top or elsewhere, the file.
pub(super) fn apply_skips(ctx: &mut Ctx) -> bool {
    if ctx.skips.is_empty() {
        return true;
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for &line in &ctx.skips {
        let at_top = ctx
            .src
            .lines()
            .take(line.saturating_sub(1))
            .all(|l| l.trim().is_empty());
        if at_top {
            return false;
        }
        if let Some(f) = ctx
            .funcs
            .iter()
            .filter(|f| line >= f.start_line && line <= f.end_line)
            .max_by_key(|f| f.start_line)
        {
            spans.push((f.start_line, f.end_line));
            continue;
        }
        let below = ctx
            .funcs
            .iter()
            .filter(|f| f.start_line > line && f.start_line - line <= MAX_DIRECTIVE_GAP)
            .min_by_key(|f| f.start_line)
            // "directly above": every line between the marker and the
            // definition is non-blank, so a detached comment stays file-wide
            .filter(|f| {
                ctx.src
                    .lines()
                    .skip(line)
                    .take(f.start_line - line - 1)
                    .all(|l| !l.trim().is_empty())
            });
        match below {
            Some(f) => spans.push((f.start_line, f.end_line)),
            None => return false,
        }
    }

    // Drop the skipped functions and everything the walk saw inside them,
    // including their entries in the call-target indices: a skipped function
    // is neither a definition nor a place calls resolve to.
    let hit = |l: usize| spans.iter().any(|&(s, e)| l >= s && l <= e);
    ctx.funcs.retain(|f| !hit(f.start_line));
    ctx.consts.retain(|c| !hit(c.line));
    ctx.notes.retain(|n| !hit(n.line));
    ctx.calls.retain(|c| !hit(c.call_line));
    ctx.loose_calls.retain(|c| !hit(c.line));
    ctx.uses.retain(|u| !hit(u.line));
    ctx.constructs.retain(|u| !hit(u.line));
    ctx.imports.retain(|i| !hit(i.line));
    ctx.labels.retain(|l| !hit(l.start_line));
    // a name one of whose definitions is withdrawn may still reach that one, so the rest cannot stand
    // for it - the name resolves to nothing rather than to what is left
    ctx.free_index.retain(|_, targets| !targets.iter().any(|&(l, _, _)| hit(l)));
    ctx.method_index.retain(|_, targets| !targets.iter().any(|&(l, _, _)| hit(l)));
    spans.sort_unstable();
    spans.dedup();
    ctx.withdrawn = spans;
    true
}

// does any line carry a `ccc:skip` directive - how a file missing from the map
// is told apart from one that would not parse
pub fn has_skip_directive(src: &str) -> bool {
    src.lines().any(is_skip_directive)
}

// How far above a definition a directive may sit and still belong to it,
// allowing for the attribute and decorator lines a language puts in between.
// Keeps a file-header comment from being claimed by the first function far
// below it.
const MAX_DIRECTIVE_GAP: usize = 10;
