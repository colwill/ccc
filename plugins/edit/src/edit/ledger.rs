use super::diff::added_lines;
use super::{Changeset, LEDGER_NAME, LEDGER_TEXT_CAP};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::Path;

// the ledger

pub(super) fn ledger_entry(cs: &Changeset) -> Value {
    let files: Vec<Value> = cs
        .files
        .iter()
        .filter(|(_, fc)| fc.before != fc.after)
        .map(|(rel, fc)| {
            // a moved file wrote only what differs from the text it moved from
            let origin = cs.origin(rel);
            let since = match origin {
                Some(old) => cs.files[old].before.as_deref(),
                None => fc.before.as_deref(),
            };
            let written = added_lines(since, fc.after.as_deref());
            let written: String = written.chars().take(LEDGER_TEXT_CAP).collect();
            match origin {
                Some(old) => json!({"path": rel, "written": written, "from": old}),
                None => json!({"path": rel, "written": written}),
            }
        })
        .collect();
    json!({
        "id": cs.id,
        "ts": chrono::Utc::now().to_rfc3339(),
        "ops": cs.ops,
        "intent": cs.intents,
        "files": files,
    })
}

pub(super) fn ledger_append(root: &Path, entry: &Value) -> Result<(), String> {
    let dir = root.join(".ccc");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(LEDGER_NAME))
        .map_err(|e| e.to_string())?;
    writeln!(f, "{entry}").map_err(|e| e.to_string())?;
    crate::git::ignore_path(
        root,
        &format!("/.ccc/{LEDGER_NAME}"),
        "edits applied through ccc's edit tools, read back by `ccc prompts`",
    )
    .map_err(|e| e.to_string())
}
