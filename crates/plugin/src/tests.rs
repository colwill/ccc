use super::*;
use serde_json::json;
use std::path::PathBuf;

// a fresh directory of its own for one test
fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ccc-plugin-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn names_are_file_safe() {
    for ok in ["replay", "pr-summary", "a1", "x"] {
        assert!(name_ok(ok), "{ok}");
    }
    for bad in ["", "Replay", "-x", "1x", "../x", "a/b", "a.b", "a b", "a_b", &"a".repeat(41)] {
        assert!(!name_ok(bad), "{bad}");
    }
    assert_eq!(program("replay"), format!("ccc-replay{}", std::env::consts::EXE_SUFFIX));
}

#[test]
fn catalog_names_and_commands_are_each_claimed_once() {
    let mut commands = Vec::new();
    for p in catalog::PLUGINS {
        assert!(name_ok(p.name), "{}", p.name);
        commands.extend(p.commands.iter().copied());
    }
    let n = commands.len();
    commands.sort();
    commands.dedup();
    assert_eq!(n, commands.len(), "a command is claimed by two plugins");
    assert_eq!(catalog::for_command("run").map(|p| p.name), Some("server"));
    assert_eq!(catalog::for_command("replay").map(|p| p.name), Some("replay"));
    assert!(catalog::for_command("map").is_none());
    assert!(catalog::help().contains("ccc add"));
}

#[test]
fn platform_names_os_then_arch() {
    let p = release::platform();
    assert!(p.starts_with(std::env::consts::OS), "{p}");
    assert_eq!(p.matches('-').count(), 1, "{p}");
}

#[test]
fn info_reads_without_the_optional_lists() {
    let i: Info = serde_json::from_value(json!({"name": "edit", "version": "1.0.0", "api": 1, "description": "d"})).unwrap();
    assert!(i.commands.is_empty() && i.requires.is_empty());
    let back: Info = serde_json::from_str(&serde_json::to_string(&i).unwrap()).unwrap();
    assert_eq!(i, back);
}

#[test]
fn globals_hand_on_the_flags_they_were_given() {
    let g = Globals { ignore_skip: true, no_parse_cache: false, observed: vec!["a.jsonl".into()] };
    assert_eq!(g.args(), ["--ignore-skip", "--observed", "a.jsonl"]);
    assert!(Globals::default().args().is_empty());
}

#[test]
fn a_missing_plugin_says_how_to_add_it() {
    let f = Fault::missing("replay");
    assert_eq!(f.status, 404);
    assert!(f.message.contains("ccc add replay"), "{}", f.message);
}

fn info(name: &str) -> Info {
    Info { name: name.into(), version: "1.0.0".into(), api: API, description: String::new(), commands: vec![], requires: vec![] }
}

#[cfg(unix)]
#[test]
fn a_link_matches_each_answer_to_its_call() {
    use std::time::Duration;
    // cat answers every request with itself: the same id, and no error
    let link = Link::spawn(std::process::Command::new("cat"), info("echo")).unwrap();
    for _ in 0..3 {
        assert_eq!(link.call("ping", json!({"n": 1}), Duration::from_secs(5)), Ok(serde_json::Value::Null));
    }
    link.notify("rescanned", json!({}));
    assert!(link.alive());
}

#[cfg(unix)]
#[test]
fn a_link_to_a_plugin_that_stopped_says_so() {
    use std::time::Duration;
    let link = Link::spawn(std::process::Command::new("true"), info("gone")).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while link.alive() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    let err = link.call("ping", json!({}), Duration::from_secs(5)).unwrap_err();
    assert_eq!(err.status, 502, "{}", err.message);
}

// A release in a directory, as `ccc add` reads one over file://: a plugin `demo` that requires
// `base`, each a script that answers `--ccc-plugin` as the plugin it is.
#[cfg(unix)]
fn fake_release(root: &std::path::Path, demo_says: &str) -> String {
    use sha2::{Digest, Sha256};
    let here = release::platform();
    let mut plugins = Vec::new();
    for (name, says, requires) in [("base", "base", vec![]), ("demo", demo_says, vec!["base".to_string()])] {
        let file = format!("ccc-{name}-1.0.0-{here}");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --ccc-plugin ] || exit 3\necho '{}'\n",
            json!({"name": says, "version": "1.0.0", "api": API, "description": name, "requires": requires})
        );
        std::fs::write(root.join(&file), &script).unwrap();
        let sha: String = Sha256::digest(script.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        plugins.push(json!({
            "name": name, "version": "1.0.0", "api": API, "description": name, "requires": requires,
            "assets": {here.clone(): {"file": file, "sha256": sha, "size": script.len()}}
        }));
    }
    let manifest = json!({"schema": release::SCHEMA, "ccc": "2.0.0", "plugins": plugins});
    std::fs::write(root.join(release::MANIFEST), manifest.to_string()).unwrap();
    format!("file://{}/", root.display())
}

#[cfg(unix)]
#[test]
fn add_fetches_checks_and_records_a_plugin_and_what_it_requires() {
    let root = scratch("add");
    let base = fake_release(&root.join("release").tap_mkdir(), "demo");
    let dir = root.join("plugins");

    let added = release::add(&dir, &base, &["demo".into()], false).unwrap();
    let names: Vec<&str> = added.iter().map(|a| a.info.name.as_str()).collect();
    assert_eq!(names, ["base", "demo"], "what it requires goes in first");
    assert_eq!(added[0].required_by.as_deref(), Some("demo"));
    assert!(dir.join(program("demo")).is_file());
    let rec = place::read_record(&dir, "demo").unwrap();
    assert_eq!(rec.info.requires, ["base"]);
    assert!(rec.source.starts_with("file://"));
    assert_eq!(place::ask(&dir.join(program("demo"))).map(|i| i.name).as_deref(), Some("demo"));

    // the same version again is kept, unless forced
    let again = release::add(&dir, &base, &["demo".into()], false).unwrap();
    assert!(again.iter().all(|a| a.kept));
    let forced = release::add(&dir, &base, &["demo".into()], true).unwrap();
    assert!(forced.iter().all(|a| !a.kept && a.replaced.as_deref() == Some("1.0.0")));

    // a name the release does not carry adds nothing, and says what it does carry
    let err = release::add(&dir, &base, &["nope".into()], false).unwrap_err().to_string();
    assert!(err.contains("base, demo") || err.contains("demo, base"), "{err}");

    let removed = release::remove(&dir, &["demo".into()]).unwrap();
    assert_eq!(removed[0].version.as_deref(), Some("1.0.0"));
    assert!(!dir.join(program("demo")).exists() && place::read_record(&dir, "demo").is_none());
    assert!(release::remove(&dir, &["demo".into()]).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn add_refuses_a_file_that_says_it_is_another_plugin() {
    let root = scratch("liar");
    let base = fake_release(&root.join("release").tap_mkdir(), "server");
    let dir = root.join("plugins");
    let err = release::add(&dir, &base, &["demo".into()], false).unwrap_err().to_string();
    assert!(err.contains("says it is server"), "{err}");
    assert!(!dir.join(program("demo")).exists());
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".part")), "the checked file is not left behind");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn add_refuses_a_file_that_does_not_match_its_checksum() {
    let root = scratch("tamper");
    let rel = root.join("release").tap_mkdir();
    let base = fake_release(&rel, "demo");
    let file = format!("ccc-base-1.0.0-{}", release::platform());
    let mut bytes = std::fs::read(rel.join(&file)).unwrap();
    let at = bytes.len() - 2;
    bytes[at] ^= 1;
    std::fs::write(rel.join(&file), bytes).unwrap();
    let err = release::add(&root.join("plugins"), &base, &["demo".into()], false).unwrap_err().to_string();
    assert!(err.contains("sha256"), "{err}");
    assert!(!root.join("plugins").join(program("base")).exists());
    let _ = std::fs::remove_dir_all(&root);
}

trait TapMkdir {
    fn tap_mkdir(self) -> Self;
}

impl TapMkdir for PathBuf {
    fn tap_mkdir(self) -> PathBuf {
        std::fs::create_dir_all(&self).unwrap();
        self
    }
}
