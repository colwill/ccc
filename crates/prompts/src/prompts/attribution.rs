use super::text::truncate;
use super::{Attribution, PromptRef, Turn, EDIT_TEXT_CAP, MAX_AGREED_LINES, MAX_TEMPORAL_GAP_SECS};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// attribution
// ccc:skip
fn as_ref_of(
    turn: &Turn,
    evidence: &str,
    lines: Option<[usize; 2]>,
    proposed: Option<String>,
    agreed: Option<String>,
) -> PromptRef {
    PromptRef {
        turn: turn.id.clone(),
        agent: turn.agent.clone(),
        ts: turn.ts.clone(),
        prompt: turn.prompt.clone(),
        evidence: evidence.to_string(),
        lines,
        proposed,
        agreed,
    }
}

// the 1-based line an anchor sits on in `text`
// ccc:skip
fn line_of(text: &str, anchor: &str) -> Option<usize> {
    text.lines()
        .position(|l| l.trim() == anchor || l.contains(anchor))
        .map(|i| i + 1)
}

// what is at `from_line` onward
// ccc:skip
fn agreed_text(text: &str, from_line: usize, proposed: Option<&str>) -> Option<String> {
    let want = proposed
        .map(|p| p.lines().count().max(1))
        .unwrap_or(1)
        .min(MAX_AGREED_LINES);
    let lines: Vec<&str> = text.lines().collect();
    let start = from_line.checked_sub(1)?;
    let end = (start + want).min(lines.len());
    (start < end).then(|| truncate(&lines[start..end].join("\n"), EDIT_TEXT_CAP))
}

// Tie each changed file to the requests that produced it. `hunks` is the changed line ranges per path;
// `times` is when each was last written, in epoch seconds - its commit time if committed, else its mtime.
pub fn attribute(
    root: &Path,
    turns: &[Turn],
    hunks: &BTreeMap<String, Vec<(usize, usize)>>,
    times: &BTreeMap<String, i64>,
) -> Attribution {
    let mut by_file: BTreeMap<String, Vec<PromptRef>> = BTreeMap::new();

    // the strong rungs: the request said which file it wrote
    for turn in turns {
        for edit in &turn.edits {
            let Some(ranges) = hunks.get(&edit.path) else {
                continue;
            };
            // is what it wrote still there, inside something that changed?
            // when it is, also read what is at that span today
            let mut agreed = None;
            let pinned = edit.anchor.as_ref().and_then(|a| {
                let text = fs::read_to_string(root.join(&edit.path)).ok()?;
                let line = line_of(&text, a)?;
                let span = ranges
                    .iter()
                    .find(|&&(s, e)| s <= line && line <= e)
                    // a brand new file is one open-ended range: pinning inside
                    // it would claim a precision the range does not have
                    .filter(|&&(_, e)| e != usize::MAX)
                    .map(|&(s, e)| [s, e]);
                if span.is_some() {
                    agreed = agreed_text(&text, line, edit.proposed.as_deref());
                }
                span
            });
            let r = match pinned {
                Some(span) => as_ref_of(turn, "content-match", Some(span), edit.proposed.clone(), agreed),
                None => as_ref_of(turn, "tool-edit", None, None, None),
            };
            by_file.entry(edit.path.clone()).or_default().push(r);
        }
    }

    // the weak rung: a file changed inside a request's window, and no request
    // named it. Bash edits and copilot edits both land here
    for (path, _) in hunks.iter() {
        if by_file.contains_key(path) {
            continue;
        }
        let Some(&written) = times.get(path) else {
            continue;
        };
        if let Some(turn) = window_owner(turns, written) {
            by_file
                .entry(path.clone())
                .or_default()
                .push(as_ref_of(turn, "temporal", None, None, None));
        }
    }

    for refs in by_file.values_mut() {
        refs.sort_by(|a, b| (a.rank(), &a.ts, &a.turn).cmp(&(b.rank(), &b.ts, &b.turn)));
        refs.dedup_by(|a, b| a.turn == b.turn && a.lines == b.lines);
        // a request that pinned to a span has already proved it wrote the
        // file; repeating the claim at a weaker rung says nothing new
        let pinned: BTreeSet<String> = refs
            .iter()
            .filter(|r| r.lines.is_some())
            .map(|r| r.turn.clone())
            .collect();
        refs.retain(|r| r.lines.is_some() || !pinned.contains(&r.turn));
    }

    let unattributed: Vec<String> = hunks
        .keys()
        .filter(|p| !by_file.contains_key(*p))
        .cloned()
        .collect();

    Attribution {
        by_file,
        unattributed,
    }
}

// the request that was in flight when `written` happened: the last one sent
// before it, provided it was recent enough to be the explanation
// ccc:skip
fn window_owner(turns: &[Turn], written: i64) -> Option<&Turn> {
    let mut best: Option<&Turn> = None;
    for t in turns {
        if t.epoch > written {
            break;
        }
        best = Some(t);
    }
    let t = best?;
    (written - t.epoch <= MAX_TEMPORAL_GAP_SECS).then_some(t)
}
