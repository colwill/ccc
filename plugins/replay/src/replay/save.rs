use super::exposure::exposure;
use super::narration::{share_voice, Voiced};
use super::{ask_of, blobs, branch_of, by_changeset, consent, git, git_bytes, git_in, in_the_clear, is_repo, project_records, remote_for, sealed, sha256, share, tree_of, write_ref, Consent};
use super::{ASK_LEAD_SECS, FORMAT, FORMAT_CLEAR, REF_PREFIX, UNATTRIBUTED, VOICE_PREFIX};
use crate::prompts::Asks;
use crate::runccc::{Fault, Seal};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// the branch a remote's HEAD names, else `init.defaultBranch`, else `main` or
// `master` - whichever the repository has
fn default_branch(root: &Path, remote: Option<&str>) -> Option<String> {
    if let Some(r) = remote {
        if let Some(head) = git(root, &["symbolic-ref", "--quiet", "--short", &format!("refs/remotes/{r}/HEAD")]) {
            return Some(head.strip_prefix(&format!("{r}/")).unwrap_or(&head).to_string());
        }
    }
    let has = |b: &str| {
        git(root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_some()
            || remote.is_some_and(|r| git(root, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{r}/{b}")]).is_some())
    };
    let configured = git(root, &["config", "--get", "init.defaultBranch"]).filter(|b| has(b));
    configured.or_else(|| ["main", "master"].into_iter().find(|b| has(b)).map(str::to_string))
}

// a step as a replay knows it, so one saved twice is kept once - a change by
// hand, which every server on the project finds, by what it changed
fn key_of(v: &Value) -> String {
    if v["by"] == "human" {
        return format!("hand:{}", v["texts"]);
    }
    format!("{}:{}", v["server"].as_str().unwrap_or_default(), v["seq"])
}

// a session id as a file name
fn file_safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

// the texts a step names, each with the file it was read from
fn named_texts(v: &Value, texts: &mut BTreeSet<String>, paths: &mut BTreeMap<String, String>) {
    for t in v["texts"].as_array().into_iter().flatten() {
        for side in ["before", "after"] {
            if let Some(id) = t[side].as_str() {
                texts.insert(id.to_string());
                paths.entry(id.to_string()).or_insert_with(|| t["path"].as_str().unwrap_or_default().to_string());
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct SaveOptions {
    // the branch whose replay is saved - the one checked out when none
    pub branch: Option<String>,
    // where it is pushed - the branch's upstream remote, else `origin`
    pub remote: Option<String>,
    pub push: bool,
    // save it for the default branch too, which is left out unless asked for
    pub default_branch: bool,
}

// what a save did
#[derive(Debug, Default)]
pub struct Saved {
    pub branch: String,
    // the steps added, and the sessions they went to
    pub steps: usize,
    pub sessions: Vec<String>,
    // why nothing was saved, when nothing was
    pub skipped: Option<String>,
    // the remote the replay went to, or why it did not
    pub pushed: Option<Result<String, String>>,
    // the narration that went with it
    pub voice: Option<Voiced>,
    // what looked like a secret and was taken out before anything was saved, and where
    pub redacted: Vec<String>,
    // what the replay was encrypted to, when it was
    pub sealed: Option<String>,
    // keys cached earlier stood in for a key service that could not be reached
    pub note: Option<String>,
    // the replay held something in the clear - its steps encrypted now, and its history started over without it
    pub rewritten: bool,
    pub resealed: usize,
    // a skip the person pushing must hear about - a replay that could not be encrypted, or one the project
    // does not record though they turned recording on
    pub warn: bool,
}

impl Saved {
    fn skip(branch: &str, why: &str) -> Saved {
        Saved { branch: branch.to_string(), skipped: Some(why.to_string()), ..Default::default() }
    }

    // a save a repository that encrypts its replays could not encrypt - nothing written, nothing pushed, and the person pushing told why
    fn unsealed(branch: &str, why: &Fault) -> Saved {
        let why = format!(
            "it could not be encrypted: {why}. .ccc/map.json encrypts this repository's replays and none is kept in the clear, so nothing was written or pushed - the push itself goes ahead"
        );
        Saved { warn: true, ..Saved::skip(branch, &why) }
    }

    pub fn describe(&self) -> String {
        let mut out = match &self.skipped {
            Some(why) => format!("ccc: replay of {} not saved - {why}", if self.branch.is_empty() { "this checkout" } else { &self.branch }),
            None if self.steps == 0 => format!("ccc: replay of {} rewritten in {REF_PREFIX}{}", self.branch, self.branch),
            None => format!(
                "ccc: replay of {} saved to {REF_PREFIX}{} - {} step(s) in {}",
                self.branch,
                self.branch,
                self.steps,
                self.sessions.join(", ")
            ),
        };
        if let (None, Some(sealed)) = (&self.skipped, &self.sealed) {
            out.push_str(&format!(", {sealed}"));
        }
        match &self.pushed {
            Some(Ok(remote)) => out.push_str(&format!(", pushed to {remote}")),
            Some(Err(e)) => out.push_str(&format!("\nccc: the replay was not pushed: {e}")),
            None => {}
        }
        if let Some(v) = &self.voice {
            if v.off {
                out.push_str("\nccc: its narration is not shared (`git config ccc.replay.voice` or `branch.<name>.cccVoice` is false)");
            } else if v.lines > 0 {
                let new = if v.added > 0 { format!(" ({} new)", v.added) } else { String::new() };
                let sent = match &v.pushed {
                    Some(Ok(remote)) => format!(", pushed to {remote}"),
                    _ => String::new(),
                };
                out.push_str(&format!(
                    "\nccc: its narration, {} line(s){new}, is in {VOICE_PREFIX}{}{sent} - reviewers play it without the voice",
                    v.lines, self.branch
                ));
            }
            if let Some(Err(e)) = &v.pushed {
                out.push_str(&format!("\nccc: its narration was not pushed: {e}"));
            }
            if v.withheld > 0 {
                out.push_str(&format!("\nccc: {} narration line(s) said what looks like a secret and stay on this machine", v.withheld));
            }
            if !v.off && v.unvoiced > 0 && crate::voice::ready() {
                out.push_str(&format!(
                    "\nccc: {} step(s) are not voiced yet - play the replay in the visualiser to voice them, and they go with the next push",
                    v.unvoiced
                ));
            }
        }
        if !self.redacted.is_empty() {
            let shown: Vec<&str> = self.redacted.iter().take(5).map(String::as_str).collect();
            let more = self.redacted.len().saturating_sub(shown.len());
            out.push_str(&format!(
                "\nccc: {} likely secret(s) were redacted before the replay was saved: {}{}",
                self.redacted.len(),
                shown.join("; "),
                if more > 0 { format!("; and {more} more") } else { String::new() }
            ));
        }
        if self.rewritten {
            out.push_str(&format!(
                "\nccc: warning - the replay held {} step(s) in the clear, saved by a ccc that does not encrypt or before .ccc/map.json asked for it - they are encrypted now, and its history starts over without them",
                self.resealed
            ));
        }
        if let Some(note) = &self.note {
            out.push_str(&format!("\nccc: {note}"));
        }
        out
    }

    // something worth saying even when asked to be quiet - steps saved, narration sent, a push that failed, or a replay that could not be encrypted
    pub fn news(&self) -> bool {
        self.skipped.is_none()
            || self.warn
            || !self.redacted.is_empty()
            || matches!(self.pushed, Some(Err(_)))
            || self.voice.as_ref().is_some_and(|v| v.added > 0 || matches!(v.pushed, Some(Err(_))))
    }
}

// Save a branch's replay: the feed's steps it lacks, filed by agent session, committed to its replay ref
// and pushed beside the branch. The default branch keeps none unless asked to.
pub fn save(root: &Path, opts: &SaveOptions) -> Result<Saved> {
    if !is_repo(root) {
        return Ok(Saved::skip("", "not a git repository"));
    }
    let Some(branch) = opts.branch.clone().filter(|b| !b.is_empty()).or_else(|| branch_of(root)) else {
        return Ok(Saved::skip("", "HEAD is on no branch"));
    };
    // a replay carries prompts and code, so nothing is kept until someone said yes
    if consent(root) != Consent::On {
        return Ok(Saved::skip(&branch, "session recording is off for this repository - `ccc replay enable` turns it on"));
    }
    // and only in a project whose map.json has a `replays` key - the team's yes, where the team sees it. The person
    // who turned recording on hears why nothing was kept.
    if let Err(why) = project_records(root) {
        return Ok(Saved { warn: true, ..Saved::skip(&branch, &why) });
    }
    let remote = opts.remote.clone().filter(|r| !r.is_empty()).or_else(|| remote_for(root, &branch));
    let allowed = opts.default_branch || git(root, &["config", "--bool", "ccc.replay.defaultBranch"]).as_deref() == Some("true");
    if !allowed && default_branch(root, remote.as_deref()).as_deref() == Some(branch.as_str()) {
        return Ok(Saved::skip(
            &branch,
            "it is the default branch, which keeps no replay unless asked to \
             (--default-branch, or `git config ccc.replay.defaultBranch true`)",
        ));
    }
    // a repository whose map.json encrypts its replays never keeps one in the clear - without a key there is no save, and nothing is pushed
    let sealing = match crate::runccc::team(root) {
        Ok(None) => None,
        Ok(Some(team)) => match team.seal() {
            Ok((seal, note)) => Some((team, seal, note)),
            Err(why) => return Ok(Saved::unsealed(&branch, &why)),
        },
        Err(why) => return Ok(Saved::unsealed(&branch, &why)),
    };
    let refname = format!("{REF_PREFIX}{branch}");
    // what a teammate already pushed is built on, where it runs on from this
    if let (true, Some(r)) = (opts.push, &remote) {
        let _ = git(root, &["fetch", "--quiet", "--no-tags", r, &format!("{refname}:{refname}")]);
    }
    let base = git(root, &["rev-parse", "--verify", "--quiet", &format!("{refname}^{{commit}}")]);

    // what the replay holds so far - its session files in the clear with every step in them, the hashes kept beside each sealed one, and the number each sealed session's last file has
    let tree = base.as_deref().map(|b| tree_of(root, b)).unwrap_or_default();
    let wanted: Vec<&str> = tree.iter().filter(|(p, _)| p.starts_with("sessions/") && !p.ends_with(".age")).map(|(_, id)| id.as_str()).collect();
    let held = blobs(root, &wanted);
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut have: BTreeSet<String> = BTreeSet::new();
    let mut hashed: BTreeSet<String> = BTreeSet::new();
    let mut numbered: BTreeMap<String, u64> = BTreeMap::new();
    for (path, id) in &tree {
        let Some(rest) = path.strip_prefix("sessions/") else { continue };
        let text = held.get(id).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
        match rest.split_once('/') {
            Some((dir, file)) => {
                if let Some(n) = file.strip_suffix(".jsonl.age").and_then(|n| n.parse::<u64>().ok()) {
                    let last = numbered.entry(dir.to_string()).or_default();
                    *last = (*last).max(n);
                } else if file.ends_with(".keys") {
                    hashed.extend(text.lines().map(str::to_string));
                }
            }
            None => {
                let steps = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v.get("status").is_some());
                have.extend(steps.map(|v| key_of(&v)));
                files.insert(path.clone(), text);
            }
        }
    }
    // a replay that held anything in the clear where map.json encrypts them - saved by a ccc that does not, or before it asked - is encrypted whole and starts a history of its own, so none of it stays reachable
    let clear = match (&sealing, &base) {
        (Some(_), Some(b)) => !in_the_clear(root, b).is_empty(),
        _ => false,
    };

    // the steps the feed holds for this branch that the replay does not
    let feed = std::fs::read_to_string(crate::config::feed_path(root)).unwrap_or_default();
    let mut steps: Vec<Value> = feed
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["branch"].as_str() == Some(branch.as_str()))
        .filter(|v| {
            let key = key_of(v);
            !hashed.contains(&sha256(key.as_bytes())) && have.insert(key)
        })
        .collect();
    let mut saved = Saved { branch: branch.clone(), rewritten: clear, ..Default::default() };
    // every step to commit, by the session it goes with, each with its key
    let mut sessions: BTreeMap<String, Vec<(String, Value)>> = BTreeMap::new();
    let mut texts = BTreeSet::new();
    let mut paths: BTreeMap<String, String> = BTreeMap::new();
    let mut redacted = Vec::new();
    let mut added: BTreeMap<String, usize> = BTreeMap::new();
    // what the replay held in the clear goes in again encrypted, as it was saved
    if clear {
        for text in files.values() {
            let mut s = UNATTRIBUTED.to_string();
            for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
                if v.get("status").is_none() {
                    s = v["session"].as_str().unwrap_or(UNATTRIBUTED).to_string();
                    continue;
                }
                named_texts(&v, &mut texts, &mut paths);
                sessions.entry(s.clone()).or_default().push((key_of(&v), v));
                saved.resealed += 1;
            }
        }
    }
    if !steps.is_empty() {
        steps.sort_by_key(|v| v["at"].as_u64().unwrap_or(0));
        let first = steps[0]["at"].as_u64().unwrap_or(0) as i64 / 1000;
        let turns = Asks::default().since(root, first - ASK_LEAD_SECS);
        let named = by_changeset(&turns);
        // a step no ask accounts for goes with the session it falls in
        let mut session: Option<String> = None;
        for mut v in steps {
            let key = key_of(&v);
            let ask = ask_of(v["by"] == "human", v["changeset"].as_str(), v["session"].as_str(), v["at"].as_u64().unwrap_or(0), &turns, &named);
            if let Some(t) = ask {
                session = Some(t.session.clone());
            }
            let s = session.clone().unwrap_or_else(|| UNATTRIBUTED.to_string());
            // the story goes with the replay - the ask, the agent's plan, its beats and its last word - so a reviewer needs no transcript
            let beat = ask.and_then(|t| crate::prompts::beat_at(v["at"].as_u64().unwrap_or(0), v["changeset"].as_str(), v["call"].as_str(), t));
            v["ask"] = ask.map_or(Value::Null, crate::prompts::ask_json);
            v["beat"] = json!(beat);
            // nothing that reads as a credential leaves this machine in a replay - the ask, the agent's words, the diff
            for (at, what) in crate::secrets::redact_json(&mut v) {
                redacted.push(format!("{what} in step {} ({at})", v["seq"]));
            }
            named_texts(&v, &mut texts, &mut paths);
            sessions.entry(s.clone()).or_default().push((key, v));
            *added.entry(s).or_default() += 1;
        }
    }
    if sessions.is_empty() && !clear {
        saved.skipped = Some("nothing new since it was last saved".into());
    } else {
        saved.steps = added.values().sum();
        match &sealing {
            None => {
                let mut changed = BTreeSet::new();
                for (s, steps) in &sessions {
                    let name = format!("sessions/{}.jsonl", file_safe(s));
                    let file = files
                        .entry(name.clone())
                        .or_insert_with(|| format!("{}\n", json!({"ccc_replay": FORMAT_CLEAR, "branch": branch, "session": s})));
                    for (_, v) in steps {
                        file.push_str(&v.to_string());
                        file.push('\n');
                    }
                    changed.insert(name);
                }
                redacted.extend(commit(root, &refname, base.as_deref(), &files, &changed, &texts, &paths, saved.steps)?);
            }
            Some((_, seal, note)) => {
                redacted.extend(commit_sealed(root, &refname, base.as_deref(), seal, &sessions, &texts, &paths, &numbered, clear)?);
                saved.sealed = Some(format!("encrypted to runccc project {} (key v{})", seal.project, seal.version));
                saved.note = note.clone();
            }
        }
        saved.sessions = added.into_keys().collect();
        let mut said = BTreeSet::new();
        saved.redacted = redacted.into_iter().filter(|r| said.insert(r.clone())).collect();
    }
    // a replay saved but never pushed goes along now too - never where anyone can read it, unless only the team can open it
    let local = git(root, &["rev-parse", "--verify", "--quiet", &refname]);
    let mut shareable = true;
    if let (true, Some(r), Some(l)) = (opts.push, &remote, local) {
        let withheld = match &sealing {
            // encrypted, it opens only for the team wherever it goes - but nothing left in the clear goes anywhere
            Some(_) => (!in_the_clear(root, &l).is_empty())
                .then(|| format!("{refname} still holds a replay in the clear, which a repository that encrypts its replays never pushes")),
            None => exposure(root, r).and_then(|e| e.withheld()),
        };
        if let Some(why) = withheld {
            shareable = false;
            saved.pushed = Some(Err(why));
        } else {
            share(root, r);
            // the hook's own push - `--no-verify` keeps it from running the hook again, and a history started over replaces the one that carried the clear
            let spec = format!("{}{refname}:{refname}", if clear { "+" } else { "" });
            let pushed = git_in(root, &["push", "--quiet", "--no-verify", r, &spec], b"", &[]);
            saved.pushed = Some(pushed.map(|_| r.clone()).map_err(|e| e.to_string()));
        }
    }
    let sealed = sealing.as_ref().map(|(team, seal, _)| (team, seal));
    saved.voice = share_voice(root, &branch, remote.as_deref(), opts.push && shareable, sealed);
    Ok(saved)
}

// The replay's next commit over what the ref held: session files that gained steps and the texts they name.
// Built in an index of its own, so the working tree and the user's index are never touched.
fn commit(
    root: &Path,
    refname: &str,
    base: Option<&str>,
    files: &BTreeMap<String, String>,
    changed: &BTreeSet<String>,
    texts: &BTreeSet<String>,
    // the file each text was read from, to say where a credential was taken out
    paths: &BTreeMap<String, String>,
    steps: usize,
) -> Result<Vec<String>> {
    let mut info = String::new();
    for name in changed {
        let id = git_in(root, &["hash-object", "-w", "--stdin"], files[name].as_bytes(), &[])?;
        info.push_str(&format!("100644 blob {id}\t{name}\n"));
    }
    // a text git let go of before it was saved is left out, not an error
    let ids: String = texts.iter().map(|t| format!("{t}\n")).collect();
    let found = git_in(root, &["cat-file", "--batch-check"], ids.as_bytes(), &[])?;
    let present: Vec<&str> = found
        .lines()
        .filter(|l| l.ends_with(|c: char| c.is_ascii_digit()) && l.contains(" blob "))
        .map(|l| l.split(' ').next().unwrap_or_default())
        .collect();
    // A file's text goes in with anything that reads as a credential taken out,
    // under the name its step knows it by. The text as it was stays in this
    // repository's objects, which no push of the replay reaches.
    let held = blobs(root, &present);
    let mut redacted = BTreeSet::new();
    for id in present {
        let mut blob = id.to_string();
        if let Some(text) = held.get(id).and_then(|b| std::str::from_utf8(b).ok()) {
            let (clean, found) = crate::secrets::redact(text);
            if !found.is_empty() {
                blob = git_in(root, &["hash-object", "-w", "--stdin"], clean.as_bytes(), &[])?;
                let file = paths.get(id).map(String::as_str).filter(|p| !p.is_empty()).unwrap_or("a file");
                redacted.extend(found.into_iter().map(|w| format!("{w} in {file}")));
            }
        }
        info.push_str(&format!("100644 blob {blob}\ttexts/{id}\n"));
    }
    let message = format!("ccc replay: {} - {steps} step(s)", refname.trim_start_matches(REF_PREFIX));
    write_ref(root, refname, base, &info, &message, false)?;
    Ok(redacted.into_iter().collect())
}

// A sealed replay's next commit: sessions that gained steps and their texts, encrypted to the team's key,
// each beside its steps' key hashes, so the next save need not open it. Nothing in it reads in the clear.
#[allow(clippy::too_many_arguments)]
fn commit_sealed(
    root: &Path,
    refname: &str,
    base: Option<&str>,
    seal: &Seal,
    sessions: &BTreeMap<String, Vec<(String, Value)>>,
    texts: &BTreeSet<String>,
    // the file each text was read from, to say where a credential was taken out
    paths: &BTreeMap<String, String>,
    // the number each sealed session's last file has
    numbered: &BTreeMap<String, u64>,
    fresh: bool,
) -> Result<Vec<String>> {
    let branch = refname.trim_start_matches(REF_PREFIX);
    let mut info = String::new();
    if let (true, Some(b)) = (fresh, base) {
        for (path, id) in tree_of(root, b).iter().filter(|(p, _)| sealed(p)) {
            info.push_str(&format!("100644 blob {id}\t{path}\n"));
        }
    }
    // a text git let go of before it was saved is left out, not an error - one a replay kept in the clear is taken from there
    let ids: Vec<&str> = texts.iter().map(String::as_str).collect();
    let mut held = blobs(root, &ids);
    let missing: Vec<&str> = ids.iter().copied().filter(|id| !held.contains_key(*id)).collect();
    for (id, b) in missing.into_iter().filter_map(|id| base.map(|b| (id, b))) {
        if let Some(bytes) = git_bytes(root, &["cat-file", "blob", &format!("{b}:texts/{id}")]) {
            held.insert(id.to_string(), bytes);
        }
    }
    let mut redacted = BTreeSet::new();
    let mut sealed_as: BTreeMap<&str, String> = BTreeMap::new();
    for (id, bytes) in &held {
        let mut text = bytes.clone();
        if let Ok(t) = std::str::from_utf8(bytes) {
            let (clean, found) = crate::secrets::redact(t);
            if !found.is_empty() {
                let file = paths.get(id).map(String::as_str).filter(|p| !p.is_empty()).unwrap_or("a file");
                redacted.extend(found.into_iter().map(|w| format!("{w} in {file}")));
                text = clean.into_bytes();
            }
        }
        let file = seal.seal(&text)?;
        let path = format!("texts/{}.age", sha256(&file));
        let blob = git_in(root, &["hash-object", "-w", "--stdin"], &file, &[])?;
        info.push_str(&format!("100644 blob {blob}\t{path}\n"));
        sealed_as.insert(id, path);
    }
    let mut next = numbered.clone();
    for (s, steps) in sessions {
        let dir = file_safe(s);
        let n = next.entry(dir.clone()).or_default();
        *n += 1;
        let mut named = BTreeMap::new();
        for (_, v) in steps {
            named_texts(v, &mut BTreeSet::new(), &mut named);
        }
        let named: BTreeMap<&str, &String> = named.keys().filter_map(|id| sealed_as.get(id.as_str()).map(|p| (id.as_str(), p))).collect();
        let mut jsonl = format!("{}\n", json!({"ccc_replay": FORMAT, "branch": branch, "session": s, "texts": named}));
        let mut keys = String::new();
        for (key, v) in steps {
            jsonl.push_str(&format!("{v}\n"));
            keys.push_str(&format!("{}\n", sha256(key.as_bytes())));
        }
        let blob = git_in(root, &["hash-object", "-w", "--stdin"], &seal.seal(jsonl.as_bytes())?, &[])?;
        info.push_str(&format!("100644 blob {blob}\tsessions/{dir}/{n}.jsonl.age\n"));
        let blob = git_in(root, &["hash-object", "-w", "--stdin"], keys.as_bytes(), &[])?;
        info.push_str(&format!("100644 blob {blob}\tsessions/{dir}/{n}.keys\n"));
    }
    let message = format!("ccc replay: {branch} - encrypted to runccc project {} (key v{})", seal.project, seal.version);
    write_ref(root, refname, base, &info, &message, fresh)?;
    Ok(redacted.into_iter().collect())
}
