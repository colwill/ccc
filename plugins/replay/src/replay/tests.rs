use super::*;
use super::exposure::{readable_url, without_userinfo};
use crate::prompts::Turn;
use ccc_core::step::FileText;
use std::fs;
use std::path::PathBuf;

// A look read from a transcript keeps the transcript's clock and serves the ask its own session
// made last before it - not one made a moment after, nor another session's.
#[test]
fn a_look_from_a_transcript_serves_its_own_sessions_ask() {
    let turn = |id: &str, session: &str, epoch| Turn {
        id: id.into(),
        agent: "claude".into(),
        session: session.into(),
        model: None,
        ts: String::new(),
        branch: None,
        prompt: String::new(),
        edits: Vec::new(),
        changesets: Vec::new(),
        epoch,
        beats: Vec::new(),
        resumes: false,
    };
    let turns = [turn("a", "s1", 100), turn("b", "s1", 102), turn("c", "s2", 150)];
    let named = by_changeset(&turns);
    let ask = |session, at_ms| ask_of(false, None, session, at_ms, &turns, &named).map(|t| t.id.as_str());
    // the server's own look allows for the two clocks
    assert_eq!(ask(None, 101_000), Some("b"));
    assert_eq!(ask(Some("s1"), 101_000), Some("a"));
    assert_eq!(ask(Some("s1"), 160_000), Some("b"));
    assert_eq!(ask(None, 160_000), Some("c"));
}

// a repository with a branch off `main`, and a bare remote both were pushed to
struct Repo {
    dir: PathBuf,
    work: PathBuf,
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn sh(dir: &Path, args: &[&str]) -> String {
    git(dir, args).unwrap_or_else(|| panic!("git {args:?} failed in {}", dir.display()))
}

fn repo(tag: &str) -> Repo {
    let dir = std::env::temp_dir().join(format!("ccc-replay-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let work = dir.join("work");
    fs::create_dir_all(&work).unwrap();
    sh(&dir, &["init", "--quiet", "--bare", "remote.git"]);
    sh(&work, &["init", "--quiet", "-b", "main"]);
    sh(&work, &["config", "user.name", "t"]);
    sh(&work, &["config", "user.email", "t@example.com"]);
    sh(&work, &["config", "ccc.replay", "true"]);
    fs::write(work.join("a.rs"), "fn a() {}\n").unwrap();
    sh(&work, &["add", "."]);
    sh(&work, &["commit", "--quiet", "-m", "start"]);
    sh(&work, &["remote", "add", "origin", dir.join("remote.git").to_str().unwrap()]);
    sh(&work, &["push", "--quiet", "-u", "origin", "main"]);
    sh(&work, &["remote", "set-head", "origin", "main"]);
    sh(&work, &["checkout", "--quiet", "-b", "feature"]);
    // the project records replays: its map.json has the key
    fs::create_dir_all(work.join(".ccc")).unwrap();
    fs::write(work.join(".ccc/map.json"), r#"{ "replays": {} }"#).unwrap();
    Repo { dir, work }
}

// steps onto the project's feed, as servers write them
fn feed(work: &Path, steps: &[Value]) {
    let path = crate::config::feed_path(work);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    for s in steps {
        text.push_str(&format!("{s}\n"));
    }
    fs::write(path, text).unwrap();
}

fn step(seq: u64, branch: &str, status: &str, texts: Value) -> Value {
    json!({"server": "s1", "seq": seq, "at": seq * 1000, "branch": branch, "status": status,
           "by": "agent", "tool": "edit_text", "changeset": "c1-x", "files": [], "texts": texts})
}

fn lines(work: &Path, spec: &str) -> usize {
    sh(work, &["cat-file", "blob", spec]).lines().count()
}

// A pushed branch carries its replay beside it - under a ref of its own, on the remote too, never in
// a branch's files - and a replay saved again keeps each step once.
#[test]
fn a_pushed_branch_carries_its_replay_beside_it_never_in_it() {
    let r = repo("save");
    let text = texts_of(&r.work, &[FileText { path: "a.rs".into(), before: Some("fn a() {}\n".into()), after: Some("fn a() { b(); }\n".into()) }], &mut HashMap::new());
    let id = text[0]["after"].as_str().unwrap().to_string();
    feed(&r.work, &[step(1, "feature", "staged", text.clone()), step(2, "feature", "applied", text), step(3, "main", "applied", json!([]))]);
    let push = SaveOptions { push: true, ..Default::default() };

    let saved = save(&r.work, &push).unwrap();
    assert_eq!((saved.steps, saved.skipped.as_deref()), (2, None), "{saved:?}");
    assert!(matches!(&saved.pushed, Some(Ok(remote)) if remote == "origin"), "{saved:?}");
    let theirs = sh(&r.dir, &["--git-dir", "remote.git", "for-each-ref", "--format=%(refname)"]);
    assert!(theirs.lines().any(|l| l == "refs/ccc/replay/feature"), "{theirs}");
    let files = sh(&r.work, &["ls-tree", "-r", "--name-only", "refs/ccc/replay/feature"]);
    assert!(files.contains("sessions/unattributed.jsonl") && files.contains(&format!("texts/{id}")), "{files}");
    assert!(!sh(&r.work, &["ls-tree", "-r", "--name-only", "feature"]).contains("sessions"), "never in the branch");
    assert_eq!(lines(&r.work, "refs/ccc/replay/feature:sessions/unattributed.jsonl"), 3, "a header and two steps");
    // a teammate's fetch brings replays along
    assert!(sh(&r.work, &["config", "--get-all", "remote.origin.fetch"]).contains(FETCH_SPEC));

    assert_eq!(save(&r.work, &push).unwrap().steps, 0, "nothing new");
    feed(&r.work, &[step(4, "feature", "inspect", json!([]))]);
    assert_eq!(save(&r.work, &push).unwrap().steps, 1);
    assert_eq!(lines(&r.work, "refs/ccc/replay/feature:sessions/unattributed.jsonl"), 4);
    assert_eq!(sh(&r.work, &["rev-list", "--count", "refs/ccc/replay/feature"]), "2");

    // the default branch keeps none unless asked to
    sh(&r.work, &["checkout", "--quiet", "main"]);
    let main = save(&r.work, &SaveOptions::default()).unwrap();
    assert!(main.skipped.as_deref().is_some_and(|s| s.contains("default branch")), "{main:?}");
    let asked = save(&r.work, &SaveOptions { default_branch: true, ..Default::default() }).unwrap();
    assert_eq!(asked.steps, 1);
}

// a replay's narration goes beside it under a ref of its own, out of the default fetch; a reviewer plays its steps and lines from it; turned off, it stays home
#[test]
fn a_replays_narration_goes_beside_it_and_a_reviewer_plays_it() {
    crate::voice::tests::in_cache("replay", |_| {
        let r = repo("voice");
        let text = texts_of(&r.work, &[FileText { path: "a.rs".into(), before: Some("fn a() {}\n".into()), after: Some("fn a() { b(); }\n".into()) }], &mut HashMap::new());
        feed(&r.work, &[step(1, "feature", "staged", text.clone()), step(2, "feature", "applied", text), step(3, "feature", "applied", json!([]))]);
        // the visualiser read the written step aloud - its line kept, and noted against the step
        let fp = "b".repeat(64);
        let meta = json!({"duration": 1.0, "words": [], "step": {"at": 2000, "changeset": "c1-x", "call": null}}).to_string();
        crate::voice::keep_line(&format!("{fp}.webm"), b"opus").unwrap();
        crate::voice::keep_line(&format!("{fp}.json"), meta.as_bytes()).unwrap();
        crate::voice::note_line(&r.work, &format!("{fp}.json"), meta.as_bytes()).unwrap();

        let push = SaveOptions { push: true, ..Default::default() };
        let saved = save(&r.work, &push).unwrap();
        let v = saved.voice.as_ref().unwrap();
        // the proposal is heard as its write, so two steps are heard and one of them is voiced
        assert_eq!((v.added, v.lines, v.unvoiced), (1, 1, 1), "{v:?}");
        assert!(matches!(&v.pushed, Some(Ok(remote)) if remote == "origin"), "{v:?}");
        assert!(saved.describe().contains("refs/ccc/voice/feature"), "{}", saved.describe());
        let theirs = sh(&r.dir, &["--git-dir", "remote.git", "for-each-ref", "--format=%(refname)"]);
        assert!(theirs.lines().any(|l| l == "refs/ccc/voice/feature"), "{theirs}");
        assert!(!sh(&r.work, &["config", "--get-all", "remote.origin.fetch"]).contains("voice"), "out of the default fetch");
        assert_eq!(save(&r.work, &push).unwrap().voice.map(|v| v.added), Some(0), "kept once");

        // a reviewer: the replay's steps numbered, and the line read from the narration the replay carries
        crate::voice::remove().unwrap();
        assert!(crate::voice::line(&format!("{fp}.webm")).is_none());
        assert_eq!(voice_line(&r.work, &format!("{fp}.webm")).as_deref(), Some(&b"opus"[..]));
        let played = steps(&r.work, "feature").unwrap();
        assert_eq!(played.iter().filter_map(|s| s["seq"].as_u64()).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(played.iter().all(|s| s.get("server").is_none()));
        assert_eq!(list(&r.work)[0]["branch"], "feature");

        // turned off for the branch, its narration stays home
        sh(&r.work, &["config", "branch.feature.cccVoice", "false"]);
        assert!(save(&r.work, &SaveOptions::default()).unwrap().voice.is_some_and(|v| v.off));
    });
    assert!(branch_ok("feature/x-1") && !branch_ok("../x") && !branch_ok("-x") && !branch_ok("a b") && !branch_ok("x:y"));
}

// a repository nobody said yes for keeps nothing, and a fetch there brings no replays
#[test]
fn nothing_is_recorded_until_someone_says_yes() {
    let r = repo("consent");
    sh(&r.work, &["config", "--unset", "ccc.replay"]);
    feed(&r.work, &[step(1, "feature", "applied", json!([]))]);
    assert_eq!(consent(&r.work), Consent::Unasked);
    let saved = save(&r.work, &SaveOptions { push: true, ..Default::default() }).unwrap();
    assert!(saved.skipped.as_deref().is_some_and(|s| s.contains("recording is off")), "{saved:?}");
    assert!(!saved.news(), "the hook stays quiet about it");
    assert!(git(&r.work, &["rev-parse", "--verify", "--quiet", "refs/ccc/replay/feature"]).is_none());
    install_hook(&r.work).unwrap();
    assert!(!sh(&r.work, &["config", "--get-all", "remote.origin.fetch"]).contains(FETCH_SPEC));

    set_consent(&r.work, true).unwrap();
    assert_eq!(save(&r.work, &SaveOptions::default()).unwrap().steps, 1);
    set_consent(&r.work, false).unwrap();
    assert_eq!(consent(&r.work), Consent::Off);
}

// A project records replays only where its map.json has a `replays` key, which the team sees: without one a
// person's yes records nothing, and the person pushing hears why
#[test]
fn a_project_without_a_replays_key_records_nothing() {
    let r = repo("project");
    feed(&r.work, &[step(1, "feature", "applied", json!([]))]);
    fs::write(r.work.join(".ccc/map.json"), r#"{ "services": {} }"#).unwrap();
    let saved = save(&r.work, &SaveOptions { push: true, ..Default::default() }).unwrap();
    assert!(saved.skipped.as_deref().is_some_and(|s| s.contains("no `replays` key")), "{saved:?}");
    assert!(saved.news(), "the person who said yes hears why nothing was kept");
    assert!(git(&r.work, &["rev-parse", "--verify", "--quiet", "refs/ccc/replay/feature"]).is_none());
    assert_eq!(status(&r.work)["project"]["records"], json!(false));
    assert!(explain(&r.work).contains("records no replays"));

    fs::remove_file(r.work.join(".ccc/map.json")).unwrap();
    let saved = save(&r.work, &SaveOptions::default()).unwrap();
    assert!(saved.skipped.as_deref().is_some_and(|s| s.contains("no .ccc/map.json")), "{saved:?}");

    fs::write(r.work.join(".ccc/map.json"), r#"{ "replays": {} }"#).unwrap();
    assert_eq!(save(&r.work, &SaveOptions::default()).unwrap().steps, 1);
    assert_eq!(status(&r.work)["project"]["records"], json!(true));
}

// what reads as a credential is taken out of a step and the texts it carries before the replay is committed
#[test]
fn a_replay_carries_no_secret_its_session_saw() {
    let r = repo("redact");
    let token = format!("ghp_{}", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5");
    let text = texts_of(&r.work, &[FileText { path: "a.env".into(), before: None, after: Some(format!("GH={token}\n")) }], &mut HashMap::new());
    let id = text[0]["after"].as_str().unwrap().to_string();
    let mut s = step(1, "feature", "applied", text);
    s["intent"] = json!([format!("set the token to {token}")]);
    feed(&r.work, &[s]);

    let saved = save(&r.work, &SaveOptions::default()).unwrap();
    assert_eq!(saved.steps, 1, "{saved:?}");
    assert!(saved.redacted.iter().any(|w| w.contains("intent")) && saved.redacted.iter().any(|w| w.contains("a.env")), "{:?}", saved.redacted);
    assert!(saved.news() && saved.describe().contains("redacted"));
    let session = sh(&r.work, &["cat-file", "blob", "refs/ccc/replay/feature:sessions/unattributed.jsonl"]);
    let kept = sh(&r.work, &["cat-file", "blob", &format!("refs/ccc/replay/feature:texts/{id}")]);
    assert!(!session.contains(&token) && !kept.contains(&token), "{session}\n{kept}");
    assert!(kept.contains("[redacted: a GitHub personal access token]"), "{kept}");
    // the text is still found under the name its step knows it by
    assert!(text_of(&r.work, &id).is_some());
}

// every network address is asked at https, and a path on this machine is never asked at all
#[test]
fn a_remote_is_asked_about_at_its_web_address() {
    let probe = |u: &str| readable_url(u);
    assert_eq!(probe("git@github.com:acme/app.git"), ("github.com".into(), Some("https://github.com/acme/app.git".into())));
    assert_eq!(probe("ssh://git@git.corp.io:2222/acme/app.git"), ("git.corp.io".into(), Some("https://git.corp.io/acme/app.git".into())));
    assert_eq!(probe("https://bot:tok@gitlab.corp.io:8443/a/b"), ("gitlab.corp.io".into(), Some("https://gitlab.corp.io:8443/a/b".into())));
    assert_eq!(probe("/srv/git/app.git").1, None);
    assert_eq!(probe("../remote.git").1, None);
    assert_eq!(probe("file:///srv/git/app.git").1, None);
    assert_eq!(without_userinfo("https://bot:tok@host/a/b"), "https://host/a/b");

    let e = |public, public_host, allowed| Exposure { remote: "origin".into(), url: "u".into(), host: "git.corp.io".into(), public, public_host, allowed, sealed: false };
    assert!(e(Some(false), true, false).shareable() && e(None, false, false).shareable());
    let sealed = Exposure { sealed: true, ..e(Some(true), true, false) };
    assert!(sealed.shareable() && sealed.withheld().is_none(), "an encrypted replay may go to a public remote");
    assert!(!e(Some(true), true, false).shareable(), "public on a hosting service");
    assert!(!e(Some(true), false, false).shareable(), "public on a company instance nobody allowed");
    assert!(e(Some(true), false, true).shareable(), "allowed in map.json");
    assert!(e(Some(true), false, false).withheld().is_some_and(|w| w.contains(".ccc/map.json") && w.contains("allow_public_remote")));
}

// the permission is the repository's, in map.json where the team sees it - never a setting on one machine
#[test]
fn only_map_json_allows_a_public_remote() {
    let r = repo("allow");
    assert!(!exposure(&r.work, "origin").unwrap().allowed);
    fs::create_dir_all(r.work.join(".ccc")).unwrap();
    fs::write(r.work.join(".ccc/map.json"), format!("{{ {ALLOW_PUBLIC} }}")).unwrap();
    assert!(exposure(&r.work, "origin").unwrap().allowed);
    fs::write(r.work.join(".ccc/map.json"), r#"{ "replays": { "allow_public_remote": false } }"#).unwrap();
    assert!(!exposure(&r.work, "origin").unwrap().allowed);
}

// a push that sends a token is warned of, whether or not it records a replay
#[test]
fn a_push_that_sends_a_secret_is_warned_of() {
    let r = repo("push-secret");
    sh(&r.work, &["config", "ccc.replay", "false"]);
    fs::write(r.work.join("b.env"), format!("API_TOKEN=ghp_{}\n", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5")).unwrap();
    sh(&r.work, &["add", "."]);
    sh(&r.work, &["commit", "--quiet", "-m", "oops"]);
    let head = sh(&r.work, &["rev-parse", "HEAD"]);
    let zeros = "0".repeat(40);
    let said = pre_push(&r.work, "origin", &format!("refs/heads/feature {head} refs/heads/feature {zeros}\n"));
    assert!(said.contains("b.env:1") && said.contains("GitHub personal access token"), "{said}");
    assert!(!said.contains("replay"), "recording is off: {said}");
    sh(&r.work, &["config", "ccc.secrets", "false"]);
    assert!(pre_push(&r.work, "origin", &format!("refs/heads/feature {head} refs/heads/feature {zeros}\n")).is_empty());
}

// the hook goes in once, follows ccc as it moves, never over a hook ccc
// did not write, and not at all once both its jobs are turned off
#[test]
fn the_hook_is_ccc_s_own_or_left_alone() {
    let r = repo("hook");
    let Hook::Installed(file) = install_hook(&r.work).unwrap() else { panic!("not installed") };
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(HOOK_MARK) && text.contains("hook pre-push"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(fs::metadata(&file).unwrap().permissions().mode() & 0o111, 0, "executable");
    }
    assert!(matches!(install_hook(&r.work).unwrap(), Hook::Present(_)));
    fs::write(&file, "#!/bin/sh\necho mine\n").unwrap();
    assert!(matches!(install_hook(&r.work).unwrap(), Hook::Foreign(_)));
    assert_eq!(fs::read_to_string(&file).unwrap(), "#!/bin/sh\necho mine\n");
    fs::remove_file(&file).unwrap();
    sh(&r.work, &["config", "ccc.replay", "false"]);
    assert!(matches!(install_hook(&r.work).unwrap(), Hook::Installed(_)), "secrets are still checked");
    sh(&r.work, &["config", "ccc.secrets", "false"]);
    assert!(matches!(install_hook(&r.work).unwrap(), Hook::Off));
}

use crate::runccc::tests::{client, in_config, service, Project, PROJECT};

// map.json encrypting replays to the test project at a stand-in key service
fn sealed_to(work: &Path, base: &str) {
    fs::create_dir_all(work.join(".ccc")).unwrap();
    fs::write(work.join(".ccc/map.json"), json!({"replays": {"encrypt": {"project": PROJECT, "service": base}}}).to_string()).unwrap();
}

// every object the refs under refs/ccc carry, shown as git shows it - trees by their names, commits with their messages
fn carried(dir: &Path) -> String {
    let refs = sh(dir, &["for-each-ref", "--format=%(refname)", "refs/ccc/"]);
    let mut out = String::new();
    for r in refs.lines() {
        for object in sh(dir, &["rev-list", "--objects", r]).lines() {
            let id = object.split(' ').next().unwrap();
            out.push_str(&git_raw(dir, &["cat-file", "-p", id]).unwrap_or_default());
        }
    }
    out
}

// a teammate's clone of the remote, set up for the same project, with every replay fetched
fn teammate(r: &Repo, base: &str) -> PathBuf {
    let mate = r.dir.join("mate");
    sh(&r.dir, &["clone", "--quiet", "remote.git", "mate"]);
    sealed_to(&mate, base);
    fetch_replays(&mate).unwrap();
    mate
}

// An encrypted replay carries nothing readable - prompt, code, blob ids, commit messages - and a teammate
// opens it whole through the key service, in one request, across the key versions it was sealed under.
#[test]
fn an_encrypted_replay_carries_nothing_readable_and_the_team_opens_it() {
    in_config("sealed", |config| {
        let project = Project::new();
        let s = service(project.clone());
        client(&s.base, config, true);
        let r = repo("sealed");
        sealed_to(&r.work, &s.base);
        let line = "let launch_code = 4242;";
        let text = texts_of(&r.work, &[FileText { path: "a.rs".into(), before: Some("fn a() {}\n".into()), after: Some(format!("fn a() {{ {line} }}\n")) }], &mut HashMap::new());
        let id = text[0]["after"].as_str().unwrap().to_string();
        let mut first = step(1, "feature", "applied", text);
        first["intent"] = json!(["wire the launch sequence to the red button"]);
        feed(&r.work, &[first]);

        let push = SaveOptions { push: true, ..Default::default() };
        let saved = save(&r.work, &push).unwrap();
        assert_eq!((saved.steps, saved.skipped.as_deref()), (1, None), "{saved:?}");
        assert!(matches!(&saved.pushed, Some(Ok(remote)) if remote == "origin"), "{saved:?}");
        assert!(saved.describe().contains("encrypted to runccc project prj_test (key v1)"), "{}", saved.describe());
        let files = sh(&r.work, &["ls-tree", "-r", "--name-only", "refs/ccc/replay/feature"]);
        assert!(files.lines().all(sealed), "{files}");
        assert!(files.contains("sessions/unattributed/1.jsonl.age") && files.contains("sessions/unattributed/1.keys"), "{files}");
        let remote = r.dir.join("remote.git");
        let theirs = carried(&remote);
        for plain in ["launch sequence", "launch_code", id.as_str()] {
            assert!(!theirs.contains(plain), "{plain} is readable under refs/ccc");
        }
        assert_eq!(save(&r.work, &push).unwrap().steps, 0, "kept once, known without opening it");
        assert_eq!(s.count("/unwrap"), 0, "a save never opens what it saved");

        // a new key version after someone left - new saves go to it, and both open
        project.lock().unwrap().keys.push(age::x25519::Identity::generate());
        feed(&r.work, &[step(2, "feature", "applied", json!([]))]);
        let saved = save(&r.work, &push).unwrap();
        assert!(saved.describe().contains("(key v2)"), "{}", saved.describe());
        assert!(sh(&r.work, &["ls-tree", "-r", "--name-only", "refs/ccc/replay/feature"]).contains("sessions/unattributed/2.jsonl.age"));

        let mate = teammate(&r, &s.base);
        let played = open(&mate, "feature").unwrap();
        assert_eq!(s.count("/unwrap"), 1, "the whole replay opens in one request");
        assert_eq!(played.len(), 2);
        assert_eq!(played[0]["intent"][0], "wire the launch sequence to the red button");
        assert!(git(&mate, &["cat-file", "-e", &id]).is_none(), "the teammate never had the text in the clear");
        assert!(text_of(&mate, &id).is_some_and(|t| t.contains(line)), "the text opens from the replay");
        assert_eq!(steps(&mate, "feature").unwrap().len(), 2);
        assert_eq!(s.count("/unwrap"), 1, "an open replay keeps its keys while it is open");
    });
}

// A repository that encrypts its replays never saves one it cannot encrypt - signed out, off the team,
// unpaid, out of reach - and says why; a reviewer who cannot open one is told why, not a decryption error.
#[test]
fn a_replay_that_cannot_be_encrypted_is_not_saved_and_says_why() {
    in_config("unsealed", |config| {
        let project = Project::new();
        let s = service(project.clone());
        let r = repo("unsealed");
        sealed_to(&r.work, &s.base);
        feed(&r.work, &[step(1, "feature", "applied", json!([]))]);
        let push = SaveOptions { push: true, ..Default::default() };
        let nothing = |r: &Repo| {
            git(&r.work, &["rev-parse", "--verify", "--quiet", "refs/ccc/replay/feature"]).is_none()
                && sh(&r.dir, &["--git-dir", "remote.git", "for-each-ref", "refs/ccc/"]).is_empty()
        };

        assert_eq!(status(&r.work)["encrypt"], json!({ "project": PROJECT, "service": s.base, "login": null }));
        let saved = save(&r.work, &push).unwrap();
        let why = saved.skipped.clone().unwrap_or_default();
        assert!(why.contains("could not be encrypted") && why.contains("ccc login"), "{why}");
        assert!(saved.warn && saved.news() && nothing(&r), "{saved:?}");
        let head = sh(&r.work, &["rev-parse", "HEAD"]);
        let said = pre_push(&r.work, "origin", &format!("refs/heads/feature {head} refs/heads/feature {}\n", "0".repeat(40)));
        assert!(said.contains("could not be encrypted"), "the push hears it: {said}");

        client(&s.base, config, true);
        assert_eq!(status(&r.work)["encrypt"]["login"], "dev");
        project.lock().unwrap().down = true;
        let why = save(&r.work, &push).unwrap().skipped.unwrap_or_default();
        assert!(why.contains("could not help just now") && why.contains("last day"), "{why}");
        project.lock().unwrap().down = false;
        project.lock().unwrap().member = false;
        assert!(save(&r.work, &push).unwrap().skipped.unwrap_or_default().contains("isn't on the team"));
        project.lock().unwrap().member = true;
        project.lock().unwrap().paid = false;
        assert!(save(&r.work, &push).unwrap().skipped.unwrap_or_default().contains("not paid for"));
        assert!(nothing(&r), "nothing written or pushed");

        // keys the service gave within the day stand in while it is down - the unpaid answer kept last would not
        project.lock().unwrap().paid = true;
        client(&s.base, config, false).keys(PROJECT).unwrap();
        project.lock().unwrap().down = true;
        let saved = save(&r.work, &push).unwrap();
        assert_eq!(saved.steps, 1, "{saved:?}");
        assert!(saved.describe().contains("could not be reached, so the replay was sealed to key v1"), "{}", saved.describe());
        project.lock().unwrap().down = false;

        project.lock().unwrap().member = false;
        let off = open(&r.work, "feature").unwrap_err();
        assert_eq!(off.status(), 403);
        assert!(off.to_string().contains("isn't on the team"), "{off}");
        project.lock().unwrap().member = true;
        project.lock().unwrap().paid = false;
        let unpaid = open(&r.work, "feature").unwrap_err();
        assert_eq!(unpaid.status(), 402);
        assert!(unpaid.to_string().contains("isn't paid for"), "{unpaid}");
    });
}

// A replay saved in the clear (before map.json asked for encryption, or by an older ccc) is warned of,
// and the next save encrypts it whole and starts its history over, so none of it stays reachable.
#[test]
fn a_replay_left_in_the_clear_is_encrypted_whole() {
    in_config("reseal", |config| {
        let project = Project::new();
        let s = service(project.clone());
        client(&s.base, config, true);
        let r = repo("reseal");
        let line = "let launch_code = 4242;";
        let text = texts_of(&r.work, &[FileText { path: "a.rs".into(), before: None, after: Some(format!("{line}\n")) }], &mut HashMap::new());
        let id = text[0]["after"].as_str().unwrap().to_string();
        feed(&r.work, &[step(1, "feature", "staged", text.clone()), step(2, "feature", "applied", text)]);
        let push = SaveOptions { push: true, ..Default::default() };
        assert_eq!(save(&r.work, &push).unwrap().steps, 2, "format 1, in the clear");
        let remote = r.dir.join("remote.git");
        assert!(carried(&remote).contains("launch_code"));
        assert_eq!(steps(&r.work, "feature").unwrap().len(), 2, "format 1 still opens");

        sealed_to(&r.work, &s.base);
        assert!(explain(&r.work).contains("refs/ccc/replay/feature holds a replay in the clear"), "{}", explain(&r.work));
        feed(&r.work, &[step(3, "feature", "applied", json!([]))]);
        let saved = save(&r.work, &push).unwrap();
        assert_eq!((saved.steps, saved.resealed, saved.rewritten), (1, 2, true), "{saved:?}");
        assert!(saved.describe().contains("history starts over"), "{}", saved.describe());
        assert!(matches!(&saved.pushed, Some(Ok(_))), "{saved:?}");
        assert!(in_the_clear(&remote, "refs/ccc/replay/feature").is_empty(), "no history in the clear on the remote");
        assert!(!carried(&remote).contains("launch_code"));
        assert!(held_in_the_clear(&r.work).is_empty());

        let mate = teammate(&r, &s.base);
        assert_eq!(open(&mate, "feature").unwrap().len(), 3, "every step, sealed now");
        assert!(text_of(&mate, &id).is_some_and(|t| t.contains(line)));
    });
}

// a replay's narration is encrypted beside it - each line under a name of its own, an encrypted index saying which is which - and a reviewer plays it
#[test]
fn encrypted_narration_goes_beside_it_and_a_reviewer_plays_it() {
    crate::voice::tests::in_cache("sealed-voice", |_| {
        in_config("sealed-voice", |config| {
            let project = Project::new();
            let s = service(project.clone());
            client(&s.base, config, true);
            let r = repo("sealed-voice");
            sealed_to(&r.work, &s.base);
            feed(&r.work, &[step(1, "feature", "applied", json!([])), step(2, "feature", "applied", json!([]))]);
            let fp = "c".repeat(64);
            let meta = json!({"duration": 1.0, "words": [], "text": "the agent wires the launch sequence", "step": {"at": 2000, "changeset": "c1-x", "call": null}}).to_string();
            crate::voice::keep_line(&format!("{fp}.webm"), b"opus").unwrap();
            crate::voice::keep_line(&format!("{fp}.json"), meta.as_bytes()).unwrap();
            crate::voice::note_line(&r.work, &format!("{fp}.json"), meta.as_bytes()).unwrap();

            let push = SaveOptions { push: true, ..Default::default() };
            let saved = save(&r.work, &push).unwrap();
            let v = saved.voice.as_ref().unwrap();
            assert_eq!((v.added, v.lines), (1, 1), "{v:?}");
            assert!(matches!(&v.pushed, Some(Ok(_))), "{v:?}");
            let lines = sh(&r.work, &["ls-tree", "-r", "--name-only", "refs/ccc/voice/feature"]);
            assert!(lines.lines().all(sealed) && lines.contains("index/1.json.age"), "{lines}");
            let theirs = carried(&r.dir.join("remote.git"));
            assert!(!theirs.contains(&fp) && !theirs.contains("launch sequence"), "no line named or said in the clear");
            assert_eq!(save(&r.work, &push).unwrap().voice.map(|v| v.added), Some(0), "kept once");

            let mate = teammate(&r, &s.base);
            fetch_voice(&mate, "feature");
            crate::voice::remove().unwrap();
            let before = s.count("/unwrap");
            open(&mate, "feature").unwrap();
            assert_eq!(s.count("/unwrap"), before + 1, "the replay and its narration open in one request");
            assert_eq!(voice_line(&mate, &format!("{fp}.webm")).as_deref(), Some(&b"opus"[..]));
        });
    });
}
