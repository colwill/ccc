use super::*;
use std::fs;

// a project on disk the timeline watches - removed on drop
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str, files: &[(&str, &str)]) -> (Scratch, Live) {
    let dir = std::env::temp_dir().join(format!("ccc-vis-live-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let live = Live::build(&dir, true).unwrap();
    (Scratch(dir), live)
}

// An agent's own reads land as inspects - on the function its lines lie in, or the file a whole read took -
// each call once, and nothing for a file the map does not hold.
#[test]
fn an_agents_own_reads_land_on_the_timeline_as_inspects() {
    let (_dir, live) = scratch(
        "inspects",
        &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n\npub fn refund(n: i32) -> i32 {\n    charge(-n)\n}\n")],
    );
    let read = |call: &str, tool: &str, path: &str, lines| crate::inspect::Read {
        at_ms: 1,
        session: "s1".into(),
        call: call.into(),
        tool: tool.into(),
        path: path.into(),
        lines,
        why: Some(format!("why {call}")),
    };
    live.timeline_reads(vec![read("t1", "Read", "src/pay.rs", Some((6, 6))), read("t2", "Bash", "src/pay.rs", None), read("t3", "Read", "notes.txt", None)]);
    live.timeline_reads(vec![read("t1", "Read", "src/pay.rs", Some((6, 6)))]);
    let all = live.timeline_since(0);
    let got: Vec<(&str, &str, &str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["status"].as_str().unwrap(), e["intent"][0].as_str().unwrap(), e["focus"]["level"].as_str().unwrap(), e["call"].as_str().unwrap()))
        .collect();
    assert_eq!(got, [("inspect", "Read src/pay.rs:6", "flow", "t1"), ("inspect", "Bash src/pay.rs", "code", "t2")]);
    assert_eq!(all["events"][0]["focus"]["name"], "refund");
    assert_eq!(all["events"][0]["session"], "s1");
    assert_eq!(all["events"][1]["why"], "why t2");
    let fed = fs::read_to_string(feed_path(&live.root)).unwrap();
    assert_eq!(fed.lines().count(), 2, "{fed}");
}

// A feed written before looks were inspects reads back as inspects.
#[test]
fn a_read_from_before_reads_back_as_an_inspect() {
    let mut v = json!({"status": "read", "files": [{"change": "read"}], "functions": [{"change": "read"}], "focus": {"change": "read"}});
    as_inspect(&mut v);
    assert_eq!(v, json!({"status": "inspect", "files": [{"change": "inspect"}], "functions": [{"change": "inspect"}], "focus": {"change": "inspect"}}));
    let mut code = json!({"status": "read", "focus": {"level": "code"}});
    as_inspect(&mut code);
    assert_eq!(code, json!({"status": "inspect", "focus": {"level": "code"}}));
}

// Each step goes to the latest ask before it whose calls named its changeset (staged under one ask,
// applied under the next); changes made by hand run on their own.
#[test]
fn the_timeline_groups_into_the_asks_behind_its_steps() {
    let turn = |id: &str, epoch: i64, changesets: &[&str]| crate::prompts::Turn {
        id: id.into(),
        agent: "claude".into(),
        session: "s1".into(),
        model: None,
        ts: String::new(),
        branch: None,
        prompt: format!("ask {id}"),
        edits: Vec::new(),
        changesets: changesets.iter().map(|c| c.to_string()).collect(),
        epoch,
        beats: Vec::new(),
        resumes: false,
    };
    let step = |seq: u64, secs: u64, human: bool, changeset: Option<&str>| StepRef {
        seq,
        at: secs * 1000,
        human,
        changeset: changeset.map(str::to_string),
        session: None,
        call: None,
    };
    let turns = [turn("a", 100, &["c1"]), turn("b", 200, &["c1", "c2"])];
    let steps = [
        // staged under the first ask
        step(1, 110, false, Some("c1")),
        step(2, 150, true, None),
        step(3, 160, true, None),
        // applied under the next
        step(4, 210, false, Some("c1")),
        step(5, 220, false, Some("c2")),
        // no transcript names it
        step(6, 230, false, Some("c9")),
        // a look names no changeset, so it serves the ask made last before it
        step(7, 240, false, None),
    ];
    let v = group_by_ask(&steps, &turns);
    let groups: Vec<(&str, Option<&str>, Vec<u64>)> = v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            let seqs = g["steps"].as_array().unwrap().iter().filter_map(|s| s.as_u64()).collect();
            (g["kind"].as_str().unwrap(), g["ask"]["id"].as_str(), seqs)
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("ask", Some("a"), vec![1]),
            ("hand", None, vec![2, 3]),
            ("ask", Some("b"), vec![4, 5]),
            ("agent", None, vec![6]),
            ("ask", Some("b"), vec![7]),
        ]
    );
    assert_eq!(v["groups"][0]["ask"]["prompt"], "ask a");
    assert_eq!(v["groups"][0]["ask"]["at"], 100_000);
}

// a step goes to the beat of its ask it came in - its own call's, the latest naming its changeset by then, or the one being spoken
#[test]
fn a_step_lands_in_the_beat_it_came_in() {
    let beat = |at: u64, calls: &[&str], changesets: &[&str]| crate::prompts::Beat {
        text: format!("at {at}"),
        at,
        calls: calls.iter().map(|c| c.to_string()).collect(),
        changesets: changesets.iter().map(|c| c.to_string()).collect(),
        wrote: Vec::new(),
    };
    let turn = crate::prompts::Turn {
        id: "a".into(),
        agent: "claude".into(),
        session: "s1".into(),
        model: None,
        ts: String::new(),
        branch: None,
        prompt: "ask".into(),
        edits: Vec::new(),
        changesets: vec!["c1".into()],
        epoch: 100,
        beats: vec![beat(100_000, &["t1"], &[]), beat(110_000, &["t2"], &["c1"]), beat(120_000, &["t3"], &["c1"]), beat(130_000, &[], &[])],
        resumes: false,
    };
    let step = |at: u64, changeset: Option<&str>, call: Option<&str>| StepRef {
        seq: 1,
        at,
        human: false,
        changeset: changeset.map(str::to_string),
        session: None,
        call: call.map(str::to_string),
    };
    assert_eq!(beat_of(&step(105_000, None, Some("t1")), &turn), Some(0));
    // staged under the second beat, applied under the third
    assert_eq!(beat_of(&step(111_000, Some("c1"), None), &turn), Some(1));
    assert_eq!(beat_of(&step(121_000, Some("c1"), None), &turn), Some(2));
    // a look through ccc's own read tools names no call - it goes to the beat being spoken
    assert_eq!(beat_of(&step(115_000, None, None), &turn), Some(1));
    let ask = ask_json(&turn);
    assert_eq!((ask["plan"].as_str(), ask["outcome"].as_str()), (Some("at 100000"), Some("at 130000")));
    assert_eq!(ask["beats"].as_array().map(Vec::len), Some(4));
}
