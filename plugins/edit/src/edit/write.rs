use super::confine::{confine, read_opt};
use super::diff::counts;
use super::ledger::{ledger_append, ledger_entry};
use super::sweep::{sweep, Hit};
use super::{Changeset, Outcome, Store, APPLIED_PHRASE, LIST_CAP, MAX_APPLIED};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

// writing

// every file of a changeset written or none - each checked against what is expected there, swapped in through a temp file
fn write_all(root: &Path, cs: &Changeset, forward: bool) -> Result<Vec<String>, String> {
    let mut plan: Vec<(String, PathBuf, Option<&String>, Option<&String>)> = Vec::new();
    for (rel, fc) in cs.files.iter().filter(|(_, fc)| fc.before != fc.after) {
        let (expect, next) = if forward {
            (fc.before.as_ref(), fc.after.as_ref())
        } else {
            (fc.after.as_ref(), fc.before.as_ref())
        };
        let (_, abs) = confine(root, rel)?;
        let now = read_opt(&abs).map_err(|e| format!("reading {rel}: {e}"))?;
        if now.as_ref() != expect {
            return Err(format!(
                "{rel} changed on disk since it was {} - nothing was written",
                if forward { "staged" } else { "applied" }
            ));
        }
        plan.push((rel.clone(), abs, expect, next));
    }

    // stage every new text beside its target first, so a full disk fails before anything lands
    let mut temps: Vec<Option<PathBuf>> = Vec::new();
    let drop_temps = |temps: &[Option<PathBuf>]| {
        for t in temps.iter().flatten() {
            let _ = fs::remove_file(t);
        }
    };
    for (rel, abs, _, next) in &plan {
        let Some(next) = next else {
            temps.push(None);
            continue;
        };
        let staged = (|| -> std::io::Result<PathBuf> {
            if let Some(dir) = abs.parent() {
                fs::create_dir_all(dir)?;
            }
            let name = abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let tmp = abs.with_file_name(format!(".{name}.{}.ccc-tmp", cs.id));
            fs::write(&tmp, next.as_bytes())?;
            if let Ok(meta) = fs::metadata(abs) {
                fs::set_permissions(&tmp, meta.permissions())?;
            }
            Ok(tmp)
        })();
        match staged {
            Ok(t) => temps.push(Some(t)),
            Err(e) => {
                drop_temps(&temps);
                return Err(format!("writing {rel}: {e} - nothing was written"));
            }
        }
    }

    // swap in, putting back what already landed if any swap fails
    let mut done: Vec<(&PathBuf, Option<&String>)> = Vec::new();
    for (i, (rel, abs, expect, _)) in plan.iter().enumerate() {
        let swapped = match &temps[i] {
            Some(tmp) => fs::rename(tmp, abs),
            None => fs::remove_file(abs),
        };
        if let Err(e) = swapped {
            for (abs, prev) in done.iter().rev() {
                let _ = match prev {
                    Some(t) => fs::write(abs, t.as_bytes()),
                    None => fs::remove_file(abs),
                };
            }
            drop_temps(&temps[i..]);
            return Err(format!("writing {rel}: {e} - every file was put back"));
        }
        done.push((abs, *expect));
    }
    for (i, (_, abs, _, _)) in plan.iter().enumerate() {
        if temps[i].is_none() {
            prune_empty(root, abs);
        }
    }
    Ok(plan.into_iter().map(|p| p.0).collect())
}

// the directories above a removed file that it left empty, up to the root - `remove_dir` takes only an empty one
fn prune_empty(root: &Path, file: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir.filter(|d| *d != root && d.starts_with(root)) {
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

// writes a pending changeset, then checks every renamed name is gone
pub fn apply(root: &Path, store: &mut Store, id: &str) -> Result<Outcome, String> {
    let id = id.trim();
    let cs = store.pending.remove(id).ok_or_else(|| {
        if store.applied.iter().any(|c| c.id == id) {
            format!("changeset `{id}` is already applied")
        } else {
            format!("no pending changeset `{id}`")
        }
    })?;
    let written = match write_all(root, &cs, true) {
        Ok(w) => w,
        Err(e) => {
            store.pending.insert(id.to_string(), cs);
            return Err(format!("{e}\nchangeset `{id}` is still pending - `edit_discard` it and stage again"));
        }
    };
    // a move is told at its new path - the old one is the other half of it
    let vacated: BTreeSet<&str> = written.iter().filter_map(|rel| cs.origin(rel)).collect();
    let listed: Vec<&String> = written.iter().filter(|rel| !vacated.contains(rel.as_str())).collect();
    let mut out = format!("# edit_apply - {APPLIED_PHRASE}`{id}`\n{} file(s) written:\n", listed.len());
    for rel in listed {
        let fc = &cs.files[rel];
        let what = match (cs.origin(rel), &fc.before, &fc.after) {
            (Some(old), _, _) => match counts(cs.files[old].before.as_deref(), fc.after.as_deref()) {
                (0, 0) => format!("moved from {old}"),
                (adds, dels) => format!("moved from {old}, +{adds} -{dels}"),
            },
            (None, None, _) => "new file".to_string(),
            (None, _, None) => "removed".to_string(),
            (None, before, after) => {
                let (adds, dels) = counts(before.as_deref(), after.as_deref());
                format!("+{adds} -{dels}")
            }
        };
        out.push_str(&format!("  {rel} ({what})\n"));
    }
    if !cs.renames.is_empty() {
        let olds: BTreeSet<String> = cs.renames.keys().cloned().collect();
        let empty = Changeset {
            id: String::new(),
            ops: Vec::new(),
            files: BTreeMap::new(),
            renames: BTreeMap::new(),
            moved: BTreeMap::new(),
            intents: Vec::new(),
            calls: Vec::new(),
        };
        let still: Vec<Hit> = sweep(root, &empty, &olds).hits;
        if still.is_empty() {
            let names: Vec<String> = olds.iter().map(|o| format!("`{o}`")).collect();
            out.push_str(&format!("verified: no identifier in the project is still named {}\n", names.join(", ")));
        } else {
            out.push_str(&format!(
                "still named the old way ({}) - left alone on purpose, or another symbol:\n",
                still.len()
            ));
            for h in still.iter().take(LIST_CAP) {
                out.push_str(&format!("{}:{} `{}`\n", h.path, h.line, h.quote));
            }
        }
    }
    if let Err(e) = ledger_append(root, &ledger_entry(&cs)) {
        out.push_str(&format!("note: the edit ledger was not written ({e}) - `prompts` will not see this change\n"));
    }
    out.push_str(&format!(
        "undo: `edit_revert` changeset=\"{id}\"\nnext: `test_triggers` names the tests this puts at risk\n"
    ));
    let activity = cs.steps("applied");
    store.applied.push(cs);
    if store.applied.len() > MAX_APPLIED {
        store.applied.remove(0);
    }
    Ok(Outcome { text: out, wrote: true, activity })
}

// puts back every file an applied changeset wrote, provided none changed since
pub fn revert(root: &Path, store: &mut Store, id: &str) -> Result<Outcome, String> {
    let id = id.trim();
    let at = store.applied.iter().rposition(|c| c.id == id).ok_or_else(|| {
        if store.pending.contains_key(id) {
            format!("changeset `{id}` was never applied - `edit_discard` drops it")
        } else {
            format!("no applied changeset `{id}` - the last {MAX_APPLIED} applied while this server runs can be reverted")
        }
    })?;
    let cs = store.applied.remove(at);
    let written = match write_all(root, &cs, false) {
        Ok(w) => w,
        Err(e) => {
            store.applied.insert(at, cs);
            return Err(e);
        }
    };
    let _ = ledger_append(
        root,
        &json!({"id": id, "ts": chrono::Utc::now().to_rfc3339(), "reverted": true}),
    );
    let mut out = format!("# edit_revert - reverted changeset `{id}`\n{} file(s) put back:\n", written.len());
    for rel in &written {
        out.push_str(&format!("  {rel}\n"));
    }
    Ok(Outcome { text: out, wrote: true, activity: cs.steps("reverted") })
}

// drops one pending changeset, or all of them
pub fn discard(store: &mut Store, id: Option<&str>) -> Result<Outcome, String> {
    let dropped: Vec<Changeset> = match id.map(str::trim).filter(|i| !i.is_empty()) {
        Some(id) => vec![store
            .pending
            .remove(id)
            .ok_or_else(|| format!("no pending changeset `{id}`"))?],
        None => std::mem::take(&mut store.pending).into_values().collect(),
    };
    let ids: Vec<&str> = dropped.iter().map(|c| c.id.as_str()).collect();
    Ok(Outcome {
        text: if dropped.is_empty() {
            "nothing pending - no changeset to discard\n".into()
        } else {
            format!("discarded {} - nothing was written\n", ids.join(", "))
        },
        wrote: false,
        activity: dropped.iter().map(|c| c.activity("discarded")).collect(),
    })
}
