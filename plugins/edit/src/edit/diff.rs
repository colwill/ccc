use super::{Changeset, DIFF_CAP};
use std::collections::BTreeSet;

pub(super) use ccc_core::textdiff::{added_lines, counts};
pub use ccc_core::textdiff::{hunks, unified, Hunk};

// the whole changeset as a diff, capped
pub(super) fn preview(cs: &Changeset) -> String {
    let mut lines: Vec<String> = Vec::new();
    // a move is told once, at its new path - not as its whole text removed and written again
    let vacated: BTreeSet<&str> = cs.files.keys().filter_map(|rel| cs.origin(rel)).collect();
    for (rel, fc) in cs.files.iter().filter(|(rel, fc)| fc.before != fc.after && !vacated.contains(rel.as_str())) {
        match cs.origin(rel) {
            Some(old) => {
                let was = cs.files[old].before.as_deref();
                lines.push(format!("rename {old} -> {rel}"));
                if was != fc.after.as_deref() {
                    let mut diff = unified(rel, was, fc.after.as_deref());
                    diff[0] = format!("--- a/{old}");
                    lines.extend(diff);
                }
            }
            None => lines.extend(unified(rel, fc.before.as_deref(), fc.after.as_deref())),
        }
    }
    if lines.is_empty() {
        return "the changeset leaves every file as it is\n".into();
    }
    let total = lines.len();
    let mut out = String::from("```diff\n");
    for l in lines.iter().take(DIFF_CAP) {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str("```\n");
    if total > DIFF_CAP {
        out.push_str(&format!(
            "… {} more diff line(s) not shown - the whole change is staged\n",
            total - DIFF_CAP
        ));
    }
    out
}
