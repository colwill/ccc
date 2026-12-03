use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

// the ledger `edit_apply` appends to under `.ccc/` - `prompts` reads it back
pub const LEDGER_NAME: &str = "edits.jsonl";
// the phrase an applied changeset is reported with - `prompts` reads it out of transcripts
pub const APPLIED_PHRASE: &str = "applied changeset ";

// what each applied changeset wrote, by id, without the ones reverted since - for `prompts`
pub fn ledger(root: &Path) -> BTreeMap<String, Vec<(String, String)>> {
    let mut out = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(root.join(".ccc").join(LEDGER_NAME)) else {
        return out;
    };
    for v in raw.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let Some(id) = v.get("id").and_then(|i| i.as_str()) else {
            continue;
        };
        if v.get("reverted").and_then(|r| r.as_bool()).unwrap_or(false) {
            out.remove(id);
            continue;
        }
        let files: Vec<(String, String)> = v
            .get("files")
            .and_then(|f| f.as_array())
            .into_iter()
            .flatten()
            .filter_map(|f| {
                Some((
                    f.get("path")?.as_str()?.to_string(),
                    f.get("written").and_then(|w| w.as_str()).unwrap_or_default().to_string(),
                ))
            })
            .collect();
        out.insert(id.to_string(), files);
    }
    out
}

// One ledger line as any server reads it back: a changeset applied - what it
// did, why, and what it wrote to each file - or one reverted.
#[derive(Debug, Clone)]
pub struct LedgerLine {
    pub id: String,
    pub reverted: bool,
    pub ops: Vec<String>,
    pub intent: Vec<String>,
    // each file, and the lines the changeset added to it
    pub files: Vec<(String, String)>,
}

// how far the ledger runs now - a reader starting here sees only what comes next
pub fn ledger_len(root: &Path) -> u64 {
    fs::metadata(root.join(".ccc").join(LEDGER_NAME)).map_or(0, |m| m.len())
}

// The ledger lines past byte `from`, and the byte they end at. A line still being written waits for
// the next read; a ledger shorter than `from` was started again, so it is read from the top.
pub fn ledger_since(root: &Path, from: u64) -> (Vec<LedgerLine>, u64) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(root.join(".ccc").join(LEDGER_NAME)) else {
        return (Vec::new(), 0);
    };
    let from = if f.metadata().map_or(0, |m| m.len()) < from { 0 } else { from };
    let mut tail = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_err() || f.read_to_end(&mut tail).is_err() {
        return (Vec::new(), from);
    }
    let end = tail.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let strs = |v: &Value, k: &str| -> Vec<String> {
        v.get(k)
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    let lines = String::from_utf8_lossy(&tail[..end])
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            Some(LedgerLine {
                id: v.get("id")?.as_str()?.to_string(),
                reverted: v.get("reverted").and_then(|r| r.as_bool()).unwrap_or(false),
                ops: strs(&v, "ops"),
                intent: strs(&v, "intent"),
                files: v
                    .get("files")
                    .and_then(|f| f.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|f| {
                        let written = f.get("written").and_then(|w| w.as_str()).unwrap_or_default();
                        Some((f.get("path")?.as_str()?.to_string(), written.to_string()))
                    })
                    .collect(),
            })
        })
        .collect();
    (lines, from + end as u64)
}

// every changeset id an answer names - staged, applied, reverted or dropped
pub fn changeset_ids(answer: &str) -> Vec<String> {
    let mut out: Vec<String> = answer
        .match_indices("changeset `")
        .map(|(i, m)| {
            answer[i + m.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<String>()
        })
        .filter(|id| !id.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

// the changeset ids an answer reports as applied
pub fn applied_ids(answer: &str) -> Vec<String> {
    answer
        .match_indices(APPLIED_PHRASE)
        .map(|(i, _)| {
            answer[i + APPLIED_PHRASE.len()..]
                .trim_start_matches('`')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<String>()
        })
        .filter(|id| !id.is_empty())
        .collect()
}
