use super::playback::{clear_steps, open_sealed};
use super::{git, git_in, in_the_clear, sealed, sha256, tree_of, write_ref, REF_PREFIX, VOICE_PREFIX};
use crate::runccc::{Seal, Team};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

// what a save did with a replay's narration
#[derive(Debug, Default)]
pub struct Voiced {
    // turned off, for the branch or everywhere
    pub off: bool,
    // the lines the narration ref holds now, and those this save added
    pub lines: usize,
    pub added: usize,
    // steps of the replay no line reads yet
    pub unvoiced: usize,
    // lines that said what looks like a secret, kept on this machine
    pub withheld: usize,
    // the remote it went to, or why it did not
    pub pushed: Option<Result<String, String>>,
}

// the lines the replay's steps were read with, committed beside it under a ref of their own and pushed with it - unless narration is not shared - each sealed under a name of its own where replays are encrypted, with a sealed index saying which line is which
pub(super) fn share_voice(root: &Path, branch: &str, remote: Option<&str>, push: bool, sealing: Option<(&Team, &Seal)>) -> Option<Voiced> {
    let off = |key: &str| git(root, &["config", "--bool", key]).as_deref() == Some("false");
    if off("ccc.replay.voice") || off(&format!("branch.{branch}.cccVoice")) {
        return Some(Voiced { off: true, ..Default::default() });
    }
    let refname = format!("{VOICE_PREFIX}{branch}");
    let base = git(root, &["rev-parse", "--verify", "--quiet", &format!("{refname}^{{commit}}")]);
    let replay = format!("{REF_PREFIX}{branch}");
    // the replay's steps and the lines its narration holds, by name - sealed ones opened together, in one request to the key service
    let (steps, held, clear) = match sealing {
        None => {
            let commit = git(root, &["rev-parse", "--verify", "--quiet", &format!("{replay}^{{commit}}")]);
            let steps = commit.map(|c| clear_steps(root, &c, &tree_of(root, &c))).unwrap_or_default();
            let lines = base.as_deref().map(|b| tree_of(root, b)).unwrap_or_default();
            let held: BTreeSet<String> = lines.into_keys().filter_map(|p| p.strip_prefix("lines/").map(str::to_string)).collect();
            (steps, held, false)
        }
        // no voice and no line read on this machine - nothing to share, and no reason to open the replay
        Some(_) if !crate::voice::ready() && !crate::voice::noted(root) => return None,
        Some((team, _)) => match open_sealed(root, team, &[replay, refname.clone()], false) {
            Ok(opened) => {
                let steps: Vec<Value> = opened.iter().flat_map(|o| o.steps.iter().cloned()).collect();
                let held: BTreeSet<String> = opened.iter().flat_map(|o| o.lines.keys().cloned()).collect();
                (steps, held, base.as_deref().is_some_and(|b| !in_the_clear(root, b).is_empty()))
            }
            Err(why) => {
                let why = format!("the replay could not be opened to see which of its steps are voiced - {why}");
                return Some(Voiced { pushed: Some(Err(why)), ..Default::default() });
            }
        },
    };
    if steps.is_empty() {
        return None;
    }
    let read = crate::voice::lines_for(root, &steps);
    // the steps the visualiser reads - a proposal written later is read as its write
    let written: BTreeSet<&str> = steps.iter().filter(|v| v["status"] == "applied").filter_map(|v| v["changeset"].as_str()).collect();
    let heard: BTreeSet<String> = steps
        .iter()
        .filter(|v| !(v["status"] == "staged" && v["changeset"].as_str().is_some_and(|c| written.contains(c))))
        .map(crate::voice::step_key)
        .collect();
    let mut voiced = Voiced { unvoiced: heard.iter().filter(|k| !read.contains_key(*k)).count(), ..Default::default() };
    let mut info = String::new();
    // sealed - each new line's name to the file that seals it, for the index this save adds
    let mut index = serde_json::Map::new();
    for fp in read.values().collect::<BTreeSet<_>>() {
        // a line that said a credential is not shared - its words, and the voice reading them, carry it
        let said = crate::voice::line(&format!("{fp}.json"))
            .and_then(|(meta, _)| serde_json::from_slice::<Value>(&meta).ok())
            .and_then(|m| m["text"].as_str().map(str::to_string))
            .unwrap_or_default();
        if !crate::secrets::scan(&said).is_empty() {
            voiced.withheld += 1;
            continue;
        }
        for ext in ["webm", "json"] {
            let name = format!("{fp}.{ext}");
            if held.contains(&name) {
                continue;
            }
            let Some((bytes, _)) = crate::voice::line(&name) else { continue };
            let (path, bytes) = match sealing {
                None => (format!("lines/{name}"), bytes),
                // named for a hash of what sealing made, never of what the line says
                Some((_, seal)) => {
                    let Ok(sealed) = seal.seal(&bytes) else { continue };
                    let path = format!("lines/{}.age", sha256(&sealed));
                    index.insert(name, json!(path));
                    (path, sealed)
                }
            };
            let Ok(id) = git_in(root, &["hash-object", "-w", "--stdin"], &bytes, &[]) else { continue };
            info.push_str(&format!("100644 blob {id}\t{path}\n"));
            if ext == "webm" {
                voiced.added += 1;
            }
        }
    }
    voiced.lines = held.iter().filter(|n| n.ends_with(".webm")).count() + voiced.added;
    let mut message = format!("ccc narration: {branch} - {} line(s)", voiced.lines);
    if let Some((_, seal)) = sealing {
        message = format!("ccc narration: {branch} - encrypted to runccc project {} (key v{})", seal.project, seal.version);
        let tree = base.as_deref().map(|b| tree_of(root, b)).unwrap_or_default();
        if !index.is_empty() {
            let n = tree.keys().filter_map(|p| p.strip_prefix("index/")?.strip_suffix(".json.age")?.parse::<u64>().ok()).max().unwrap_or(0) + 1;
            let file = seal.seal(Value::Object(index).to_string().as_bytes()).and_then(|f| git_in(root, &["hash-object", "-w", "--stdin"], &f, &[]));
            match file {
                Ok(id) => info.push_str(&format!("100644 blob {id}\tindex/{n}.json.age\n")),
                Err(e) => {
                    voiced.pushed = Some(Err(e.to_string()));
                    return Some(voiced);
                }
            }
        }
        // a history started over carries what was sealed, and none of what was not
        if clear {
            for (path, id) in tree.iter().filter(|(p, _)| sealed(p)) {
                info.push_str(&format!("100644 blob {id}\t{path}\n"));
            }
        }
    }
    if !info.is_empty() || clear {
        if let Err(e) = write_ref(root, &refname, base.as_deref(), &info, &message, clear) {
            voiced.pushed = Some(Err(e.to_string()));
            return Some(voiced);
        }
    }
    let local = git(root, &["rev-parse", "--verify", "--quiet", &refname]);
    if let (true, Some(r), Some(l)) = (push, remote, local) {
        if sealing.is_some() && !in_the_clear(root, &l).is_empty() {
            voiced.pushed = Some(Err(format!("{refname} still holds narration in the clear, which a repository that encrypts its replays never pushes")));
            return Some(voiced);
        }
        let spec = format!("{}{refname}:{refname}", if clear { "+" } else { "" });
        let pushed = git_in(root, &["push", "--quiet", "--no-verify", r, &spec], b"", &[]);
        voiced.pushed = Some(pushed.map(|_| r.to_string()).map_err(|e| e.to_string()));
    }
    Some(voiced)
}
