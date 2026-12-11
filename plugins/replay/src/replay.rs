use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

mod exposure;
mod hook;
mod narration;
mod playback;
mod save;

pub use exposure::{exposure, exposure_here, Exposure, ALLOW_PUBLIC};
pub use hook::{install_hook, pre_push, Hook};
pub use narration::Voiced;
pub use playback::{branch_ok, fetch_replays, fetch_voice, list, open, steps, text_of, voice_line};
pub use save::{save, SaveOptions, Saved};
// the default build's, which the live timeline uses as well
pub use crate::git::{branch_of, is_repo, texts_of};
pub use crate::prompts::{ask_of, by_changeset};

// a branch's replay, beside the branches rather than in them
pub const REF_PREFIX: &str = "refs/ccc/replay/";
// what a fetch takes as well, so a teammate's `git fetch` brings the replays
const FETCH_SPEC: &str = "+refs/ccc/replay/*:refs/ccc/replay/*";
// marks a pre-push hook as the one ccc wrote
const HOOK_MARK: &str = "# ccc: save the replay of each branch pushed";
// the format a session file declares on its first line - 2 is sealed, a file per save encrypted to the team's key
const FORMAT: u64 = 2;
// what a session file kept in the clear declares - one per session, each save appending to it
const FORMAT_CLEAR: u64 = 1;
// where a branch's narration lives - beside its replay but out of the default fetch, so only a reviewer who opens the replay fetches it
pub const VOICE_PREFIX: &str = "refs/ccc/voice/";
// asks are looked for this long before a replay's first new step
const ASK_LEAD_SECS: i64 = 4 * 3600;
// the session of steps no ask accounts for, before any that one does
const UNATTRIBUTED: &str = "unattributed";

// git in `root`, its output trimmed - none when it fails
fn git(root: &Path, args: &[&str]) -> Option<String> {
    git_raw(root, args).map(|s| s.trim().to_string())
}

// git in `root`, its output as it came
fn git_raw(root: &Path, args: &[&str]) -> Option<String> {
    git_bytes(root, args).map(|b| String::from_utf8_lossy(&b).into_owned())
}

// git in `root`, its output as bytes - a sealed file is not text
fn git_bytes(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git").arg("-C").arg(root).args(args).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

// git fed `input`, with `env` set - an error carries what git said
fn git_in(root: &Path, args: &[&str], input: &[u8], env: &[(&str, &str)]) -> Result<String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running git")?;
    child.stdin.take().context("git's stdin")?.write_all(input)?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// Whether this repository records its agent sessions as replays. A replay
// carries prompts and code, so nothing is kept until someone says yes - asked
// once, by `ccc run` on a terminal or by the editor, and kept in
// `git config ccc.replay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Consent {
    // nobody has said - recording stays off, and ccc asks
    Unasked,
    On,
    Off,
}

pub fn consent(root: &Path) -> Consent {
    match git(root, &["config", "--bool", "ccc.replay"]).as_deref() {
        Some("true") => Consent::On,
        Some("false") => Consent::Off,
        _ => Consent::Unasked,
    }
}

// Whether this project records replays at all: only where `.ccc/map.json` has a `replays` key - the project's
// yes, given where the whole team sees it. Each person still says yes for themselves (`consent`); without the
// key nobody's yes records anything. `Err` says why not, and what turns it on.
pub fn project_records(root: &Path) -> Result<(), String> {
    let config = crate::config::ChangesConfig::load(root)
        .map_err(|e| format!(".ccc/map.json could not be read ({e:#}), so no replay is recorded until it can be"))?;
    match (config.replays.is_some(), crate::config::ChangesConfig::path(root).is_some()) {
        (true, _) => Ok(()),
        (false, true) => Err("this project's .ccc/map.json has no `replays` key, so it records no replays - \
                              `\"replays\": {}` there turns recording on"
            .to_string()),
        (false, false) => Err("this project has no .ccc/map.json, so it records no replays - one with \
                               `\"replays\": {}` turns recording on"
            .to_string()),
    }
}

// Recording turned on or off for this repository; it never widens where replays may go:
// a remote anyone can read gets none unless `.ccc/map.json` allows it.
pub fn set_consent(root: &Path, on: bool) -> Result<Hook> {
    if !is_repo(root) {
        return Ok(Hook::NotRepo);
    }
    git_in(root, &["config", "ccc.replay", if on { "true" } else { "false" }], b"", &[])?;
    install_hook(root)
}

// where recording stands for this repository - what `ccc replay status --json` answers and the editor asks from
pub fn status(root: &Path) -> Value {
    let repo = is_repo(root);
    // the runccc project replays here are encrypted to, and who on this machine is signed in to save them - null when none is
    let encrypt = match crate::runccc::team(root) {
        Ok(Some(team)) => json!({
            "project": team.project,
            "service": team.client.base,
            "login": team.client.signed_in().map(|s| s.login),
        }),
        Ok(None) => Value::Null,
        Err(why) => json!({ "error": why.to_string() }),
    };
    // whether the project records replays at all - its map.json's `replays` key - whatever anyone here said
    let project = match project_records(root) {
        Ok(()) => json!({ "records": true }),
        Err(why) => json!({ "records": false, "why": why }),
    };
    json!({
        "repo": repo,
        "consent": consent(root),
        "project": project,
        "exposure": if repo { exposure_here(root) } else { None },
        "encrypt": encrypt,
    })
}

// the same, said for a person
pub fn explain(root: &Path) -> String {
    if !is_repo(root) {
        return "ccc: not a git repository - there is nothing to keep a replay beside".into();
    }
    let project = project_records(root);
    let on = consent(root) == Consent::On && project.is_ok();
    let mut out = match consent(root) {
        Consent::On if project.is_ok() => "ccc: session recording is on - each branch pushed saves its replay to refs/ccc/replay/<branch>, beside it".to_string(),
        Consent::On => "ccc: session recording is turned on here, but this project records no replays".to_string(),
        Consent::Off => "ccc: session recording is off for this repository - `ccc replay enable` turns it on".to_string(),
        Consent::Unasked => "ccc: session recording has not been turned on for this repository - `ccc replay enable` turns it on".to_string(),
    };
    if let Err(why) = &project {
        out.push_str(&format!("\nccc: {why}"));
    }
    if let Some(e) = exposure_here(root) {
        let line = match (e.public, e.withheld()) {
            (_, Some(why)) => why,
            (Some(true), None) if e.sealed => format!("{} answers without signing in, but replays are encrypted to the team's key, so only the team opens them", e.remote),
            (Some(true), None) => format!("{} answers without signing in, and .ccc/map.json allows replays to it ({ALLOW_PUBLIC})", e.remote),
            (Some(false), _) => format!("{} needs a sign-in to read, so a replay pushed there reaches only people who can read the code", e.remote),
            (None, _) => format!("could not tell whether {} ({}) can be read without signing in", e.remote, e.url),
        };
        out.push_str(&format!("\nccc: {line}"));
    }
    if on {
        out.push_str("\nccc: anything in a replay that looks like a secret is redacted before it is saved");
    }
    match crate::runccc::team(root) {
        Ok(Some(team)) => {
            let login = if team.client.signed_in().is_none() { " - `ccc login` signs in to save them" } else { "" };
            out.push_str(&format!("\nccc: replays are encrypted to runccc project {} before they are saved, so only its team opens them{login}", team.project));
            for r in held_in_the_clear(root) {
                out.push_str(&format!(
                    "\nccc: warning - {r} holds a replay in the clear, saved by a ccc that does not encrypt or before .ccc/map.json asked for it - the next push of its branch encrypts it"
                ));
            }
        }
        Ok(None) => {}
        Err(why) => out.push_str(&format!("\nccc: replays are not saved here - {why}")),
    }
    out
}

// the replay and narration refs here that hold anything in the clear, in their history or now
pub fn held_in_the_clear(root: &Path) -> Vec<String> {
    let refs = git(root, &["for-each-ref", "--format=%(refname)", REF_PREFIX, VOICE_PREFIX]).unwrap_or_default();
    refs.lines().filter(|r| !in_the_clear(root, r).is_empty()).map(str::to_string).collect()
}

// the remote a branch tracks, else `origin`, else the first there is
fn remote_for(root: &Path, branch: &str) -> Option<String> {
    let tracked = git(root, &["config", "--get", &format!("branch.{branch}.remote")]).filter(|r| !r.is_empty() && r != ".");
    tracked.or_else(|| {
        let all = git(root, &["remote"])?;
        let names: Vec<&str> = all.lines().collect();
        names.iter().find(|r| **r == "origin").or(names.first()).map(|r| r.to_string())
    })
}

// a teammate's `git fetch` from `remote` brings the replays along
fn share(root: &Path, remote: &str) {
    let key = format!("remote.{remote}.fetch");
    let specs = git(root, &["config", "--get-all", &key]).unwrap_or_default();
    if !specs.lines().any(|s| s == FETCH_SPEC) {
        let _ = git(root, &["config", "--add", &key, FETCH_SPEC]);
    }
}

// who a replay commit is by - the repository's own identity, or ccc's where it has none
fn identity(root: &Path) -> Vec<(&'static str, &'static str)> {
    if git(root, &["config", "user.email"]).is_some_and(|e| !e.is_empty()) {
        return Vec::new();
    }
    vec![
        ("GIT_AUTHOR_NAME", "ccc"),
        ("GIT_AUTHOR_EMAIL", "ccc@localhost"),
        ("GIT_COMMITTER_NAME", "ccc"),
        ("GIT_COMMITTER_EMAIL", "ccc@localhost"),
    ]
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

// a path a sealed replay keeps - an encrypted file, or the hashes of a sealed session's step keys
fn sealed(path: &str) -> bool {
    path.ends_with(".age") || path.ends_with(".keys")
}

// every file a commit holds, by path, to the blob it is
fn tree_of(root: &Path, commit: &str) -> BTreeMap<String, String> {
    let listed = git(root, &["ls-tree", "-r", commit]).unwrap_or_default();
    listed
        .lines()
        .filter_map(|l| {
            let (meta, path) = l.split_once('\t')?;
            Some((path.to_string(), meta.split(' ').nth(2)?.to_string()))
        })
        .collect()
}

// what a ref's history ever held in the clear - nothing a repository that encrypts its replays may push
fn in_the_clear(root: &Path, commit: &str) -> BTreeSet<String> {
    // `--root` - what the first commit added counts too, whatever `log.showRoot` says
    let touched = git(root, &["log", "--root", "--format=", "--name-only", "--no-renames", commit]).unwrap_or_default();
    touched.lines().filter(|p| !p.is_empty() && !sealed(p)).map(str::to_string).collect()
}

// the blobs `ids` name, as git holds them - one read for all of them
fn blobs(root: &Path, ids: &[&str]) -> HashMap<String, Vec<u8>> {
    let mut out = HashMap::new();
    let Ok(mut child) = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return out;
    };
    // written on a thread of its own: git answers as it reads, and two full pipes would stall
    let input: String = ids.iter().map(|i| format!("{i}\n")).collect();
    let stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(mut s) = stdin {
            let _ = s.write_all(input.as_bytes());
        }
    });
    let mut raw = Vec::new();
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_end(&mut raw);
    }
    let _ = writer.join();
    let _ = child.wait();
    // `<id> <type> <size>\n<bytes>\n`, one after another - a missing object is its line alone
    let mut at = 0;
    while let Some(nl) = raw[at..].iter().position(|&b| b == b'\n') {
        let head = String::from_utf8_lossy(&raw[at..at + nl]).into_owned();
        at += nl + 1;
        let parts: Vec<&str> = head.split(' ').collect();
        let (Some(id), Some(kind), Some(size)) = (parts.first(), parts.get(1), parts.get(2).and_then(|s| s.parse::<usize>().ok())) else {
            continue;
        };
        if at + size > raw.len() {
            break;
        }
        if *kind == "blob" {
            out.insert(id.to_string(), raw[at..at + size].to_vec());
        }
        at += size + 1;
    }
    out
}

// a ref's next commit - `info` entries over what it held, built in an index of its own so the working tree and the user's index are never touched - or, `fresh`, `info` alone in a history of its own, so nothing `base` reached stays reachable from the ref
fn write_ref(root: &Path, refname: &str, base: Option<&str>, info: &str, message: &str, fresh: bool) -> Result<()> {
    let index = git(root, &["rev-parse", "--git-path", "ccc-replay.index"]).context("finding the git directory")?;
    let index = root.join(index);
    let _ = std::fs::remove_file(&index);
    let index_env = index.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index_env.as_str())];
    let parent = base.filter(|_| !fresh);
    let built = (|| -> Result<String> {
        match parent {
            Some(b) => git_in(root, &["read-tree", b], b"", &env)?,
            None => git_in(root, &["read-tree", "--empty"], b"", &env)?,
        };
        git_in(root, &["update-index", "--add", "--index-info"], info.as_bytes(), &env)?;
        let tree = git_in(root, &["write-tree"], b"", &env)?;
        let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
        if let Some(b) = parent {
            args.extend(["-p", b]);
        }
        git_in(root, &args, b"", &identity(root))
    })();
    let _ = std::fs::remove_file(&index);
    let commit = built?;
    let mut args = vec!["update-ref", "-m", message, refname, commit.as_str()];
    if let Some(b) = base {
        args.push(b);
    }
    git_in(root, &args, b"", &[])?;
    Ok(())
}

#[cfg(test)]
mod tests;
