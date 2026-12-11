use super::text::{condense, said, truncate};
use super::{Beat, Turn, TurnEdit, Wrote, BEAT_CAP, EDIT_TEXT_CAP, EDIT_TOOLS, MAX_PARENT_HOPS};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// the text of a record, when it is one the user actually typed. Tool results,
// harness metadata and slash-command expansions are not requests
// ccc:skip
fn user_prompt_text(rec: &Value) -> Option<String> {
    if let Some(raw) = queued_text(rec) {
        let condensed = condense(&raw);
        return (!condensed.is_empty()).then_some(condensed);
    }
    if rec.get("type").and_then(|t| t.as_str()) != Some("user") {
        return None;
    }
    if rec.get("isMeta").and_then(|m| m.as_bool()).unwrap_or(false) {
        return None;
    }
    let content = rec.get("message")?.get("content")?;
    let raw = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => {
            // a tool result is the harness answering the model, not a request
            if blocks
                .iter()
                .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"))
            {
                return None;
            }
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    if raw.trim_start().starts_with("<command-name>")
        || raw.trim_start().starts_with("<local-command")
    {
        return None;
    }
    let condensed = condense(&raw);
    (!condensed.is_empty()).then_some(condensed)
}

// The harness's own messages carry on the request before them rather than make one. That is the summary a
// compacted conversation goes on from, and a background task's report.
fn resumes(rec: &Value) -> bool {
    rec.get("isCompactSummary").and_then(Value::as_bool).unwrap_or(false)
        || rec.get("origin").and_then(|o| o.get("kind")).and_then(Value::as_str).is_some_and(|k| k != "human")
}

// A message the user sent while the agent worked, handed over mid-turn as an attachment, not a turn:
// a request all the same, and what the agent does after it answers it.
fn queued_text(rec: &Value) -> Option<String> {
    if rec.get("type").and_then(|t| t.as_str()) != Some("attachment") {
        return None;
    }
    let a = rec.get("attachment")?;
    let is = |k: &str, want: &str| a.get(k).and_then(|v| v.as_str()).is_none_or(|v| v == want);
    let human = a.get("origin").and_then(|o| o.get("kind")).and_then(|k| k.as_str()).is_none_or(|k| k == "human");
    if a.get("type").and_then(|t| t.as_str()) != Some("queued_command") || !is("commandMode", "prompt") || !human {
        return None;
    }
    match a.get("prompt")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => Some(
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

// the longest distinctive line of what a tool wrote, for finding it again
// ccc:skip
fn anchor_of(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| l.chars().count() >= 12)
        .max_by_key(|l| l.chars().count())
        .map(|l| truncate(l, 160).trim_end_matches('…').to_string())
        .filter(|l| l.chars().count() >= 12)
}

// one `TurnEdit` for a block of text a tool wrote
fn edit_of(path: &str, tool: &str, text: Option<&str>) -> TurnEdit {
    let text = text.filter(|t| !t.trim().is_empty());
    TurnEdit {
        path: path.to_string(),
        tool: tool.to_string(),
        anchor: text.and_then(anchor_of),
        proposed: text.map(|t| truncate(t, EDIT_TEXT_CAP)),
    }
}

// what ccc's own edit tools wrote - their input is a handle, so the text comes back from the ledger `edit_apply` keeps
struct CccWrites<'a> {
    // tool_use id -> the text that call was answered with
    answers: BTreeMap<&'a str, String>,
    // changeset id -> (path, text written)
    ledger: &'a BTreeMap<String, Vec<(String, String)>>,
}

// ccc's write tools as an MCP client names them - `mcp__<server>__edit_*`
fn is_ccc_edit(name: &str) -> bool {
    name.starts_with("mcp__") && name.contains("__edit_")
}

// the files one ccc edit call wrote, by the changeset its input names or its answer reports applied
// ccc:skip
fn ccc_edits_of(block: &Value, name: &str, ccc: &CccWrites) -> Vec<TurnEdit> {
    let tool = name.rsplit("__").next().unwrap_or(name);
    // a revert takes code away, it writes nothing a request asked for
    if tool == "edit_revert" {
        return Vec::new();
    }
    let mut ids: Vec<String> = Vec::new();
    if tool == "edit_apply" {
        if let Some(c) = block.get("input").and_then(|i| i.get("changeset")).and_then(|c| c.as_str()) {
            ids.push(c.trim().to_string());
        }
    }
    if let Some(answer) = block.get("id").and_then(|i| i.as_str()).and_then(|id| ccc.answers.get(id)) {
        ids.extend(crate::ledger::applied_ids(answer));
    }
    ids.sort();
    ids.dedup();
    ids.iter()
        .filter_map(|id| ccc.ledger.get(id))
        .flatten()
        .map(|(path, written)| edit_of(path, tool, Some(written)))
        .collect()
}

// the files one `tool_use` block wrote
// ccc:skip
fn edits_of(block: &Value, root: &Path, ccc: &CccWrites) -> Vec<TurnEdit> {
    let name = block.get("name").and_then(|n| n.as_str()).unwrap_or_default();
    if is_ccc_edit(name) {
        return ccc_edits_of(block, name, ccc);
    }
    if !EDIT_TOOLS.contains(&name) {
        return Vec::new();
    }
    let Some(input) = block.get("input") else {
        return Vec::new();
    };
    let raw_path = input
        .get("file_path")
        .or_else(|| input.get("notebook_path"))
        .and_then(|p| p.as_str());
    let Some(raw_path) = raw_path else {
        return Vec::new();
    };
    let path = relativise(raw_path, root);
    match name {
        "Write" => vec![edit_of(&path, name, input.get("content").and_then(|c| c.as_str()))],
        "NotebookEdit" => vec![edit_of(&path, name, input.get("new_source").and_then(|c| c.as_str()))],
        "MultiEdit" => {
            let subs: Vec<TurnEdit> = input
                .get("edits")
                .and_then(|e| e.as_array())
                .into_iter()
                .flatten()
                .filter_map(|e| e.get("new_string").and_then(|s| s.as_str()))
                .filter(|t| !t.trim().is_empty())
                .map(|t| edit_of(&path, name, Some(t)))
                .collect();
            if subs.is_empty() {
                vec![edit_of(&path, name, None)]
            } else {
                subs
            }
        }
        _ => vec![edit_of(&path, name, input.get("new_string").and_then(|c| c.as_str()))],
    }
}

// The files one call wrote, each with the reason it gave. A ccc edit's reason is its `intent`, and what it wrote is
// what its changesets applied - the file it names where it names one (`path`, a move's `from` and `to`), else every
// file they applied; a change staged and never applied wrote nothing. Applying, dropping or undoing a changeset
// gives no reason of its own: the calls that staged it did. An editor's own write is its file, with no reason.
fn wrote_by(block: &Value, name: &str, named: &[String], root: &Path, ccc: &CccWrites) -> Vec<Wrote> {
    if !is_ccc_edit(name) {
        return edits_of(block, root, ccc).into_iter().map(|e| Wrote { path: e.path, why: None }).collect();
    }
    if matches!(name.rsplit("__").next(), Some("edit_apply" | "edit_discard" | "edit_revert")) {
        return Vec::new();
    }
    let input = block.get("input");
    let why = input
        .and_then(|i| i.get("intent"))
        .and_then(|i| i.as_str())
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_string);
    let applied: Vec<&str> = named.iter().filter_map(|c| ccc.ledger.get(c)).flatten().map(|(p, _)| p.as_str()).collect();
    let own: Vec<&str> = ["path", "from", "to"].iter().filter_map(|k| input.and_then(|i| i.get(*k)).and_then(|p| p.as_str())).collect();
    let paths: Vec<&str> = if own.is_empty() { applied } else { own.into_iter().filter(|p| applied.contains(p)).collect() };
    let mut out: Vec<Wrote> = Vec::new();
    for path in paths {
        let w = Wrote { path: path.to_string(), why: why.clone() };
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

// paths inside the project are reported the way every other ccc report reports
// them; paths outside it stay absolute, because that is what they are
// ccc:skip
fn relativise(raw: &str, root: &Path) -> String {
    let p = Path::new(raw);
    match p.strip_prefix(root) {
        Ok(rel) => crate::paths::path_str(rel),
        Err(_) => raw.to_string(),
    }
}

// ccc:skip
fn epoch_of(ts: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

// one claude transcript -> the requests it contains, each with its edits
#[cfg(test)]
pub(super) fn parse_claude(path: &Path, root: &Path) -> Vec<Turn> {
    parse_claude_with(path, root, &crate::ledger::ledger(root))
}

// ccc:skip
pub(super) fn parse_claude_with(path: &Path, root: &Path, ledger: &BTreeMap<String, Vec<(String, String)>>) -> Vec<Turn> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let records: Vec<Value> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();

    let mut by_uuid: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, r) in records.iter().enumerate() {
        if let Some(u) = r.get("uuid").and_then(|u| u.as_str()) {
            by_uuid.insert(u, i);
        }
    }

    let session = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    // every request, in the order it was made, whether or not it produced an
    // edit. `at` maps the record it came from to its slot, so the edit pass
    // below can find it again by walking the parent chain
    let mut out: Vec<Turn> = Vec::new();
    let mut at: BTreeMap<usize, usize> = BTreeMap::new();
    for (i, rec) in records.iter().enumerate() {
        let Some(prompt) = user_prompt_text(rec) else {
            continue;
        };
        let Some(uuid) = rec.get("uuid").and_then(|u| u.as_str()) else {
            continue;
        };
        let ts = rec
            .get("timestamp")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .to_string();
        at.insert(i, out.len());
        out.push(Turn {
            id: format!("claude:{session}:{uuid}"),
            agent: "claude".into(),
            session: session.clone(),
            model: None,
            epoch: epoch_of(&ts),
            ts,
            branch: rec
                .get("gitBranch")
                .and_then(|b| b.as_str())
                .filter(|b| !b.is_empty())
                .map(str::to_string),
            prompt,
            edits: Vec::new(),
            changesets: Vec::new(),
            beats: Vec::new(),
            resumes: resumes(rec),
        });
    }

    // what each tool call was answered with - the only place a ccc edit names the changeset it applied
    let mut answers: BTreeMap<&str, String> = BTreeMap::new();
    for rec in &records {
        let blocks = rec
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array());
        for b in blocks.into_iter().flatten() {
            if b.get("type").and_then(|t| t.as_str()) != Some("tool_result") {
                continue;
            }
            let Some(id) = b.get("tool_use_id").and_then(|i| i.as_str()) else {
                continue;
            };
            let text = match b.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => continue,
            };
            answers.insert(id, text);
        }
    }
    let ccc = CccWrites { answers, ledger };

    // what the agent said as it worked, each message with the calls it made next
    for rec in &records {
        if rec.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }
        let Some(blocks) = rec.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_array()) else {
            continue;
        };
        let Some(&slot) = walk_to_prompt(rec, &records, &by_uuid).and_then(|idx| at.get(&idx)) else {
            continue;
        };
        let when = rec
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map_or(0, |d| d.timestamp_millis().max(0) as u64);
        let beats = &mut out[slot].beats;
        for b in blocks {
            match b.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    let text = said(b.get("text").and_then(|t| t.as_str()).unwrap_or_default());
                    if text.is_empty() {
                        continue;
                    }
                    match beats.last_mut().filter(|l| l.calls.is_empty()) {
                        // a message that runs on before any call is the same beat
                        Some(last) => last.text = truncate(format!("{} {text}", last.text).trim(), BEAT_CAP),
                        None => beats.push(Beat { text, at: when, ..Default::default() }),
                    }
                }
                Some("tool_use") => {
                    let Some(id) = b.get("id").and_then(|i| i.as_str()) else {
                        continue;
                    };
                    let name = b.get("name").and_then(|n| n.as_str()).unwrap_or_default();
                    let named = if is_ccc_edit(name) { changesets_of(b, &ccc.answers) } else { reported_changesets(b, &ccc.answers) };
                    let wrote = wrote_by(b, name, &named, root, &ccc);
                    if beats.is_empty() {
                        beats.push(Beat { at: when, ..Default::default() });
                    }
                    if let Some(last) = beats.last_mut() {
                        last.calls.push(id.to_string());
                        last.changesets.extend(named);
                        for w in wrote {
                            if !last.wrote.contains(&w) {
                                last.wrote.push(w);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // then credit each edit - and the model that produced it - to the
    // request that led to it
    for rec in &records {
        if rec.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }
        let model = rec
            .get("message")
            .and_then(|m| m.get("model"))
            .and_then(|m| m.as_str());
        let edits: Vec<TurnEdit> = rec
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use"))
                    .flat_map(|b| edits_of(b, root, &ccc))
                    .collect()
            })
            .unwrap_or_default();
        let named: Vec<String> = rec
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
            .into_iter()
            .flatten()
            .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use"))
            .flat_map(|b| match b.get("name").and_then(|n| n.as_str()) {
                Some(name) if is_ccc_edit(name) => changesets_of(b, &ccc.answers),
                // ccc reached another way - a shell, a client naming it otherwise - answers alike
                _ => reported_changesets(b, &ccc.answers),
            })
            .collect();
        // a purely conversational reply still names the model that gave it
        if edits.is_empty() && named.is_empty() && model.is_none() {
            continue;
        }
        let Some(idx) = walk_to_prompt(rec, &records, &by_uuid) else {
            continue;
        };
        if let Some(turn) = at.get(&idx).and_then(|&slot| out.get_mut(slot)) {
            turn.edits.extend(edits);
            turn.changesets.extend(named);
            if turn.model.is_none() {
                turn.model = model.map(str::to_string);
            }
        }
    }

    for t in &mut out {
        t.edits.sort_by(|a, b| (&a.path, &a.tool).cmp(&(&b.path, &b.tool)));
        t.edits.dedup_by(|a, b| a.path == b.path && a.anchor == b.anchor);
        t.changesets.sort();
        t.changesets.dedup();
    }
    out
}

// the changesets one ccc edit call named - in what it was asked, and in its answer
fn changesets_of(block: &Value, answers: &BTreeMap<&str, String>) -> Vec<String> {
    let asked = block.get("input").and_then(|i| i.get("changeset")).and_then(|c| c.as_str());
    let mut ids: Vec<String> = asked.map(|c| c.trim().to_string()).into_iter().collect();
    if let Some(answer) = block.get("id").and_then(|i| i.as_str()).and_then(|id| answers.get(id)) {
        ids.extend(crate::ledger::changeset_ids(answer));
    }
    ids.retain(|i| !i.is_empty());
    ids
}

// the changesets ccc reported in the answer to any other call, known by the
// shape ccc gives them
fn reported_changesets(block: &Value, answers: &BTreeMap<&str, String>) -> Vec<String> {
    let answer = block.get("id").and_then(|i| i.as_str()).and_then(|id| answers.get(id));
    let ids = answer.map(|a| crate::ledger::changeset_ids(a)).unwrap_or_default();
    ids.into_iter().filter(|id| changeset_shaped(id)).collect()
}

// `c<number>-<tag>`, as ccc names a changeset
fn changeset_shaped(id: &str) -> bool {
    id.strip_prefix('c')
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(n, tag)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && !tag.is_empty())
}

// climb `parentUuid` from an assistant record to the request that led to it
// ccc:skip
fn walk_to_prompt(
    from: &Value,
    records: &[Value],
    by_uuid: &BTreeMap<&str, usize>,
) -> Option<usize> {
    let mut cursor = from.get("parentUuid").and_then(|p| p.as_str());
    let mut seen = BTreeSet::new();
    for _ in 0..MAX_PARENT_HOPS {
        let uuid = cursor?;
        if !seen.insert(uuid) {
            return None;
        }
        let idx = *by_uuid.get(uuid)?;
        if user_prompt_text(&records[idx]).is_some() {
            return Some(idx);
        }
        cursor = records[idx].get("parentUuid").and_then(|p| p.as_str());
    }
    None
}
