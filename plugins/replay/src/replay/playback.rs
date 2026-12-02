use super::{blobs, branch_of, git, git_bytes, git_in, git_raw, remote_for, sealed, share, tree_of, FETCH_SPEC, REF_PREFIX, VOICE_PREFIX};
use crate::runccc::{Fault, Keyring, Team};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// A text kept for a replay, by the object id `texts_of` gave it, filed at `texts/<id>` in the replay
// or sealed in one open here; a reviewer holds only what the replay carried, credentials taken out.
pub fn text_of(root: &Path, id: &str) -> Option<String> {
    git_raw(root, &["cat-file", "blob", id])
        .or_else(|| {
            let refs = git(root, &["for-each-ref", "--format=%(refname)", REF_PREFIX])?;
            refs.lines().find_map(|r| git_raw(root, &["cat-file", "blob", &format!("{r}:texts/{id}")]))
        })
        .or_else(|| sealed_text(root, id))
}

// the steps a replay's session files in the clear hold, as every ccc before sealing wrote them
pub(super) fn clear_steps(root: &Path, commit: &str, tree: &BTreeMap<String, String>) -> Vec<Value> {
    let mut out = Vec::new();
    for name in tree.keys().filter(|p| p.starts_with("sessions/") && !sealed(p)) {
        let text = git_raw(root, &["cat-file", "blob", &format!("{commit}:{name}")]).unwrap_or_default();
        out.extend(text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v.get("status").is_some()));
    }
    out
}

// a sealed ref opened - the steps its session files keep and the texts they name, or the lines its narration carries, with the file keys that open them held in memory only
pub(crate) struct Opened {
    root: PathBuf,
    refname: String,
    commit: String,
    keys: Arc<Keyring>,
    pub(super) steps: Vec<Value>,
    // a step's text, by the id the step names it by, to the blob that seals it
    texts: HashMap<String, String>,
    // a narration line, `<fp>.webm` or `.json`, to the blob that seals it
    pub(super) lines: HashMap<String, String>,
}

// the sealed replays open in this process - opening one closes those opened before it
static OPEN: Mutex<Vec<Arc<Opened>>> = Mutex::new(Vec::new());

// sealed refs opened together - every file key in them unwrapped by the key service in one request, for the texts and lines too where `whole`, else for session files and narration indexes alone
pub(super) fn open_sealed(root: &Path, team: &Team, refnames: &[String], whole: bool) -> Result<Vec<Opened>, Fault> {
    let listed = |p: &str| (p.starts_with("sessions/") && p.ends_with(".jsonl.age")) || (p.starts_with("index/") && p.ends_with(".json.age"));
    let mut found = Vec::new();
    let mut ids = Vec::new();
    for r in refnames {
        let Some(commit) = git(root, &["rev-parse", "--verify", "--quiet", &format!("{r}^{{commit}}")]) else { continue };
        let tree = tree_of(root, &commit);
        ids.extend(tree.iter().filter(|(p, _)| p.ends_with(".age") && (whole || listed(p))).map(|(_, id)| id.clone()));
        found.push((r.clone(), commit, tree));
    }
    let held = blobs(root, &ids.iter().map(String::as_str).collect::<Vec<_>>());
    let keys = Arc::new(team.keyring(&held.values().map(Vec::as_slice).collect::<Vec<_>>())?);
    let mut out = Vec::new();
    for (refname, commit, tree) in found {
        let mut o = Opened { root: root.to_path_buf(), refname, commit, keys: keys.clone(), steps: Vec::new(), texts: HashMap::new(), lines: HashMap::new() };
        for (path, id) in tree.iter().filter(|(p, _)| listed(p)) {
            let Some(file) = held.get(id) else { continue };
            let text = keys.open(file).map_err(|_| {
                Fault::Unusable(format!(
                    "{}:{path} opens with no version of runccc project {}'s key - the replay is damaged, or was encrypted for another project",
                    o.refname, team.project
                ))
            })?;
            let text = String::from_utf8_lossy(&text);
            if path.starts_with("index/") {
                let index: Value = serde_json::from_str(&text).unwrap_or_default();
                for (name, p) in index.as_object().into_iter().flatten() {
                    if let Some(blob) = p.as_str().and_then(|p| tree.get(p)) {
                        o.lines.insert(name.clone(), blob.clone());
                    }
                }
                continue;
            }
            for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
                if v.get("status").is_some() {
                    o.steps.push(v);
                    continue;
                }
                // the header says which sealed file holds each text its steps name
                for (id, p) in v["texts"].as_object().into_iter().flatten() {
                    if let Some(blob) = p.as_str().and_then(|p| tree.get(p)) {
                        o.texts.insert(id.clone(), blob.clone());
                    }
                }
            }
        }
        out.push(o);
    }
    Ok(out)
}

// the team a sealed replay here opens through - map.json must name it
fn sealing_team(root: &Path) -> Result<Team, Fault> {
    crate::runccc::team(root)?.ok_or_else(|| {
        Fault::Unusable("this replay is encrypted, but .ccc/map.json here names no runccc project to open it with (replays.encrypt.project)".into())
    })
}

// a branch's sealed replay as it is open here - opened through the key service where it is not, or `fresh`, which asks the service again and closes every replay opened before it
fn opened(root: &Path, branch: &str, fresh: bool) -> Result<Arc<Opened>, Fault> {
    let refname = format!("{REF_PREFIX}{branch}");
    let commit = git(root, &["rev-parse", "--verify", "--quiet", &format!("{refname}^{{commit}}")]);
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let current = |o: &&Arc<Opened>| o.root == root && o.refname == refname && Some(&o.commit) == commit.as_ref();
    if let Some(o) = open.iter().find(current).filter(|_| !fresh) {
        return Ok(o.clone());
    }
    let team = sealing_team(root)?;
    // its narration goes in the same request, where it is here already
    let opened = open_sealed(root, &team, &[refname.clone(), format!("{VOICE_PREFIX}{branch}")], true)?;
    open.retain(|o| o.root != root);
    open.extend(opened.into_iter().map(Arc::new));
    open.iter().find(current).cloned().ok_or_else(|| Fault::Unusable(format!("there is no replay of {branch} here")))
}

// a branch's narration as it is open here - opened anew once what its ref holds moved on, as when it arrives after its replay opened
fn opened_voice(root: &Path, branch: &str) -> Option<Arc<Opened>> {
    let refname = format!("{VOICE_PREFIX}{branch}");
    let commit = git(root, &["rev-parse", "--verify", "--quiet", &format!("{refname}^{{commit}}")])?;
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(o) = open.iter().find(|o| o.root == root && o.refname == refname && o.commit == commit) {
        return Some(o.clone());
    }
    let team = sealing_team(root).ok()?;
    let opened = Arc::new(open_sealed(root, &team, std::slice::from_ref(&refname), true).ok()?.pop()?);
    open.retain(|o| !(o.root == root && o.refname == refname));
    open.push(opened.clone());
    Some(opened)
}

// every step a branch's replay holds - those in the clear as they are, sealed ones through the key service
fn read(root: &Path, branch: &str, fresh: bool) -> Result<Vec<Value>, Fault> {
    let refname = format!("{REF_PREFIX}{branch}");
    let Some(commit) = git(root, &["rev-parse", "--verify", "--quiet", &format!("{refname}^{{commit}}")]) else {
        return Ok(Vec::new());
    };
    let tree = tree_of(root, &commit);
    let mut out = clear_steps(root, &commit, &tree);
    if tree.keys().any(|p| p.ends_with(".age")) {
        out.extend(opened(root, branch, fresh)?.steps.iter().cloned());
    } else if fresh {
        OPEN.lock().unwrap_or_else(|e| e.into_inner()).retain(|o| o.root != root);
    }
    Ok(out)
}

// a text a sealed replay open here carries, opened with the keys it was opened with
fn sealed_text(root: &Path, id: &str) -> Option<String> {
    let open = OPEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    open.iter().filter(|o| o.root == root).find_map(|o| {
        let file = git_bytes(root, &["cat-file", "blob", o.texts.get(id)?])?;
        String::from_utf8(o.keys.open(&file).ok()?).ok()
    })
}

// a line of the narration of a replay open here, sealed
fn sealed_line(root: &Path, name: &str) -> Option<Vec<u8>> {
    let branches: Vec<String> = {
        let open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.iter().filter(|o| o.root == root).filter_map(|o| o.refname.strip_prefix(REF_PREFIX).map(str::to_string)).collect()
    };
    branches.iter().find_map(|b| {
        let o = opened_voice(root, b)?;
        let file = git_bytes(root, &["cat-file", "blob", o.lines.get(name)?])?;
        o.keys.open(&file).ok()
    })
}

// a branch name a request may name a ref by - nothing that could step outside `refs/ccc/` or read as an option
pub fn branch_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/', '.'])
        && !name.contains("..")
        && !name.ends_with(['/', '.'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
}

// the steps of a branch's replay, oldest first and numbered - what a reviewer's visualiser plays, a sealed one from the keys it was opened with while the ref still holds what they open
pub fn steps(root: &Path, branch: &str) -> Result<Vec<Value>, Fault> {
    Ok(numbered(read(root, branch, false)?))
}

// the same, opened as a reviewer opens a replay - a sealed one asks the key service afresh, which checks the team and the payment again, and closes every replay opened before it
pub fn open(root: &Path, branch: &str) -> Result<Vec<Value>, Fault> {
    Ok(numbered(read(root, branch, true)?))
}

// a replay's steps, oldest first, numbered from one, with no server's name
fn numbered(mut steps: Vec<Value>) -> Vec<Value> {
    steps.sort_by_key(|v| v["at"].as_u64().unwrap_or(0));
    for (i, v) in steps.iter_mut().enumerate() {
        v["seq"] = json!(i + 1);
        if let Some(o) = v.as_object_mut() {
            o.remove("server");
        }
    }
    steps
}

// the replays this repository holds, newest first
pub fn list(root: &Path) -> Vec<Value> {
    git(root, &["for-each-ref", "--sort=-committerdate", "--format=%(refname)%09%(committerdate:unix)%09%(contents:subject)", REF_PREFIX])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '\t');
            let branch = parts.next()?.strip_prefix(REF_PREFIX)?.to_string();
            let at = parts.next()?.parse::<i64>().ok()?;
            Some(json!({"branch": branch, "at": at * 1000, "subject": parts.next().unwrap_or("")}))
        })
        .collect()
}

// the remote a reviewer's replays come from - the checked-out branch's, else `origin`
fn remote_here(root: &Path) -> Option<String> {
    branch_of(root).and_then(|b| remote_for(root, &b)).or_else(|| remote_for(root, ""))
}

// teammates' replays fetched - every branch's, its narration left until it is opened
pub fn fetch_replays(root: &Path) -> Result<String> {
    let remote = remote_here(root).context("this repository has no remote to fetch replays from")?;
    git_in(root, &["fetch", "--quiet", "--no-tags", &remote, FETCH_SPEC], b"", &[])?;
    share(root, &remote);
    Ok(remote)
}

// a branch's narration fetched as its replay is opened - it stays out of every other fetch
pub fn fetch_voice(root: &Path, branch: &str) {
    if let Some(remote) = remote_here(root) {
        let spec = format!("+{VOICE_PREFIX}{branch}:{VOICE_PREFIX}{branch}");
        let _ = git_in(root, &["fetch", "--quiet", "--no-tags", &remote, &spec], b"", &[]);
    }
}

// a kept line found in the narration a replay carries - for a reviewer whose machine never read it - in the clear, or sealed beside a replay open here
pub fn voice_line(root: &Path, name: &str) -> Option<Vec<u8>> {
    let refs = git(root, &["for-each-ref", "--format=%(refname)", VOICE_PREFIX]).unwrap_or_default();
    refs.lines().find_map(|r| git_bytes(root, &["cat-file", "blob", &format!("{r}:lines/{name}")])).or_else(|| sealed_line(root, name))
}
