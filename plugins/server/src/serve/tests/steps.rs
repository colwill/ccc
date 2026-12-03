use super::*;
use ccc_core::config::feed_path;
use ccc_vis::{BY_HAND, ELSEWHERE};

// Every edit-tool step (staged, applied, reverted, discarded) lands on the visualiser's timeline with the
// function it touched, and, while a visualiser is open, that function's logic drawn on each side of it.
#[test]
fn the_timeline_replays_each_edit_step() {
    let (_dir, state) = scratch(
        "timeline",
        &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n\npub fn refund(n: i32) -> i32 {\n    charge(-n)\n}\n")],
    );
    let events = |since: u64| json_of(&route(&state, "GET", &format!("/vis/events?since={since}"), b"")).clone();
    // asking opens the visualiser, so the steps after this are drawn
    assert_eq!(events(0)["latest"], 0);

    let (err, staged) = tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "    n\n", "new": "    log(n);\n    n\n"}));
    assert!(!err, "{staged}");
    let id = id_after(&staged, "changeset `");
    let (err, out) = tool(&state, "edit_apply", json!({"changeset": id}));
    assert!(!err, "{out}");
    let (err, out) = tool(&state, "edit_revert", json!({"changeset": id}));
    assert!(!err, "{out}");
    tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "charge(-n)", "new": "charge(0 - n)"}));
    tool(&state, "edit_discard", json!({}));

    let all = events(0);
    let steps = all["events"].as_array().unwrap();
    let status: Vec<&str> = steps.iter().map(|e| e["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["staged", "applied", "reverted", "staged", "discarded"]);
    assert_eq!(all["latest"], 5);
    assert_eq!(steps[0]["focus"]["level"], "flow");
    assert_eq!(steps[0]["focus"]["name"], "charge");
    assert_eq!(steps[0]["focus"]["lines_after"], json!([[2, 2]]));
    assert_eq!((steps[0]["on_disk"].as_str(), steps[1]["on_disk"].as_str()), (Some("before"), Some("after")));
    assert_eq!(steps[3]["focus"]["name"], "refund");
    assert_eq!(steps[1]["snapshot"], true);
    assert_eq!(events(4)["events"].as_array().map(Vec::len), Some(1), "only what came after");

    // an applied step draws its function as it was and as it became
    let step = json_of(&route(&state, "GET", "/vis/event?seq=2", b"")).clone();
    assert_eq!(step["event"]["status"], "applied");
    let calls = |side: &str| -> Vec<String> {
        step[side]["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["t"] == "call")
            .map(|s| s["name"].as_str().unwrap_or_default().to_string())
            .collect()
    };
    assert!(calls("before").is_empty(), "{}", step["before"]);
    assert_eq!(calls("after"), ["log"]);
    assert_eq!(route(&state, "GET", "/vis/event?seq=99", b"").status, 404);
    assert_eq!(route(&state, "GET", "/vis/event", b"").status, 400);
}

// A step staged and not written yet is drawn as the map it would leave, a part at a time - a new
// function shows, logic and all, before anything reaches the disk, and then the change that calls it.
#[test]
fn a_staged_step_is_drawn_as_the_map_it_would_leave() {
    let (dir, state) = scratch("proposed", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    let events = |since: u64| json_of(&route(&state, "GET", &format!("/vis/events?since={since}"), b"")).clone();
    events(0);
    let (err, out) = tool(
        &state,
        "edit_text",
        json!({
            "path": "src/pay.rs",
            "old": "    n\n}\n",
            "new": "    fee(n)\n}\n\npub fn fee(n: i32) -> i32 {\n    n / 100\n}\n",
            "intent": "  charge a fee  \nonly the first line is kept",
        }),
    );
    assert!(!err, "{out}");
    let all = events(0);
    let parts: Vec<(&str, &str, &str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            fn s(v: &Value) -> &str {
                v.as_str().unwrap_or("-")
            }
            (s(&e["status"]), s(&e["focus"]["level"]), s(&e["part"]["name"]), s(&e["part"]["change"]))
        })
        .collect();
    assert_eq!(parts, [("staged", "flow", "fee", "added"), ("staged", "flow", "charge", "modified")]);
    assert_eq!(all["events"][1]["intent"], json!(["charge a fee"]));
    assert_eq!(all["events"][1]["part"]["of"], 2);
    // the new function's logic draws from the text it would write, and it had no before
    let step = json_of(&route(&state, "GET", "/vis/event?seq=1", b"")).clone();
    assert_eq!(step["after"]["function"]["name"], "fee");
    assert!(step["before"].is_null(), "{}", step["before"]);
    assert!(!fs::read_to_string(dir.0.join("src/pay.rs")).unwrap().contains("fee"), "nothing was written");
}

// A change made by hand lands on the timeline as a person's step; the edit tools' own writes never do,
// and a change by hand an agent's write finds already on disk is logged just before it.
#[test]
fn a_change_made_by_hand_lands_on_the_timeline_as_a_persons() {
    let pay = |charge: &str, refund: &str| {
        format!("pub fn charge(n: i32) -> i32 {{\n    {charge}\n}}\n\npub fn refund(n: i32) -> i32 {{\n    {refund}\n}}\n")
    };
    let (dir, state) = scratch("by-hand", &[("src/pay.rs", &pay("n", "charge(-n)"))]);
    let save = |path: &str, text: &str| fs::write(dir.0.join(path), text).unwrap();
    let events = |since: u64| json_of(&route(&state, "GET", &format!("/vis/events?since={since}"), b"")).clone();
    events(0);

    // saved by hand, then picked up by a rescan
    save("src/pay.rs", &pay("n + 1", "charge(-n)"));
    tool(&state, "refresh", json!({}));
    // an agent's write, and the rescans after it, add only the agent's step
    let (err, out) = tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "charge(-n)", "new": "charge(0 - n)", "apply": true}));
    assert!(!err, "{out}");
    tool(&state, "refresh", json!({}));
    // changed by hand, then written over by an agent before any rescan
    save("src/pay.rs", &pay("n + 1", "charge(0 - n) * 1"));
    let (err, out) = tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "n + 1", "new": "n + 2", "apply": true}));
    assert!(!err, "{out}");
    // a file made by hand
    save("src/fee.rs", "pub fn fee() -> i32 {\n    1\n}\n");
    tool(&state, "refresh", json!({}));

    let all = events(0);
    let steps = all["events"].as_array().unwrap();
    let who: Vec<(&str, &str, &str)> = steps
        .iter()
        .map(|e| (e["by"].as_str().unwrap(), e["status"].as_str().unwrap(), e["focus"]["name"].as_str().unwrap_or("-")))
        .collect();
    assert_eq!(
        who,
        [
            ("human", "edited", "charge"),
            ("agent", "applied", "refund"),
            ("human", "edited", "refund"),
            ("agent", "applied", "charge"),
            ("human", "edited", "fee"),
        ]
    );
    assert_eq!(steps[0]["tool"], "by hand");
    assert!(steps[0]["changeset"].is_null(), "{}", steps[0]);
    assert_eq!(steps[0]["on_disk"], "after");
    assert_eq!(steps[4]["files"][0]["change"], "added");
    // drawn on both sides, like an agent's
    let step = json_of(&route(&state, "GET", "/vis/event?seq=1", b"")).clone();
    assert!(!step["before"].is_null() && !step["after"].is_null(), "{step}");
}

// The ledger carries this server's own writes too: a file it wrote, changed by hand later and picked up
// by a rescan, is a person's change - not the write read back as another server's.
#[test]
fn a_change_by_hand_to_a_file_this_server_wrote_is_a_persons() {
    let (dir, state) = scratch("own-write", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    let events = || json_of(&route(&state, "GET", "/vis/events?since=0", b"")).clone();
    events();
    let (err, out) = tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "intent": "charge one more", "apply": true}));
    assert!(!err, "{out}");
    // the agent's lines still there, and a function more beside them
    fs::write(dir.0.join("src/pay.rs"), "pub fn charge(n: i32) -> i32 {\n    n + 1\n}\n\npub fn fee() -> i32 {\n    1\n}\n").unwrap();
    tool(&state, "refresh", json!({}));

    let all = events();
    let steps: Vec<(&str, &str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let s = |k: &str| e[k].as_str().unwrap_or("-");
            (s("by"), s("status"), s("tool"))
        })
        .collect();
    assert_eq!(steps, [("agent", "applied", "edit_text"), ("human", "edited", BY_HAND)]);
}

// Two servers on one project: what one writes through its edit tools (a revert too), the other finds in
// the shared ledger and logs as that agent's changeset, intent and all, not as a change made by hand.
#[test]
fn another_servers_write_is_its_changeset_not_a_hand_edit() {
    let (dir, mine) = scratch(
        "elsewhere",
        &[
            ("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n"),
            ("src/fee.rs", "pub fn fee() -> i32 {\n    1\n}\n"),
        ],
    );
    let theirs = RwLock::new(MapState::build(&dir.0).unwrap());
    let events = || json_of(&route(&mine, "GET", "/vis/events?since=0", b"")).clone();
    events();
    // a server too old to share a feed leaves only the ledger
    let no_feed = || {
        let _ = fs::remove_file(feed_path(&dir.0));
    };

    let (err, out) = tool(
        &theirs,
        "edit_text",
        json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "intent": "charge one more", "apply": true}),
    );
    assert!(!err, "{out}");
    no_feed();
    let id = id_after(&out, "changeset `");
    fs::write(dir.0.join("src/fee.rs"), "pub fn fee() -> i32 {\n    2\n}\n").unwrap();
    tool(&mine, "refresh", json!({}));
    tool(&theirs, "edit_revert", json!({"changeset": id}));
    no_feed();
    tool(&mine, "refresh", json!({}));

    let all = events();
    let steps: Vec<(&str, &str, &str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let s = |k: &str| e[k].as_str().unwrap_or("-");
            (s("by"), s("status"), s("tool"), s("changeset"))
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("agent", "applied", ELSEWHERE, id.as_str()),
            ("human", "edited", BY_HAND, "-"),
            ("agent", "reverted", ELSEWHERE, id.as_str()),
        ]
    );
    assert_eq!(all["events"][0]["intent"], json!(["charge one more"]));
    assert_eq!(all["events"][0]["files"][0]["path"], "src/pay.rs");
}

// A changeset staged over several calls to one file is applied as those calls, and the file moving on
// past the first of them is the write itself - not a change made by hand.
#[test]
fn a_write_in_several_steps_is_not_a_change_by_hand() {
    let (_dir, state) = scratch("several", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    let events = || json_of(&route(&state, "GET", "/vis/events?since=0", b"")).clone();
    events();
    let (_, out) = tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n"}));
    let id = id_after(&out, "changeset `");
    tool(&state, "edit_text", json!({"path": "src/pay.rs", "changeset": id, "old": "    n + 1\n", "new": "    n + 2\n"}));
    let (err, out) = tool(&state, "edit_apply", json!({"changeset": id}));
    assert!(!err, "{out}");
    let all = events();
    let who: Vec<(&str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["by"].as_str().unwrap(), e["status"].as_str().unwrap()))
        .collect();
    assert_eq!(who, [("agent", "staged"), ("agent", "staged"), ("agent", "applied"), ("agent", "applied")]);
}

// A step logged before a restart is drawn all the same: the texts the feed kept of it are git objects,
// and the step is put back together from them when a page asks to see it.
#[test]
fn a_step_from_before_a_restart_is_drawn_from_its_kept_texts() {
    let (dir, before) = scratch("rebuilt", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&dir.0).args(args).output().unwrap();
    git(&["init", "-q"]);
    drop(before);
    let before = RwLock::new(MapState::build(&dir.0).unwrap());
    let (err, out) = tool(&before, "edit_text", json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "apply": true}));
    assert!(!err, "{out}");
    drop(before);
    let after = RwLock::new(MapState::build(&dir.0).unwrap());
    let all = json_of(&route(&after, "GET", "/vis/events?since=0", b"")).clone();
    let step = all["events"].as_array().unwrap().iter().find(|e| e["status"] == "applied").expect("the write").clone();
    assert_eq!(step["snapshot"], true, "{step}");
    let seq = step["seq"].as_u64().unwrap();
    let drawn = json_of(&route(&after, "GET", &format!("/vis/event?seq={seq}"), b"")).clone();
    assert_eq!(drawn["before"]["function"]["name"], "charge", "{drawn}");
    assert!(!drawn["after"].is_null(), "{drawn}");
}

// A server started on a project picks the timeline up where the servers
// before it left it, so a restart loses none of what agents did.
#[test]
fn a_restarted_server_carries_the_timeline_on() {
    let (dir, before) = scratch("restored", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    tool(&before, "references", json!({"symbol": "charge"}));
    let (err, out) = tool(&before, "edit_text", json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "apply": true}));
    assert!(!err, "{out}");
    drop(before);
    let after = RwLock::new(MapState::build(&dir.0).unwrap());
    let all = json_of(&route(&after, "GET", "/vis/events?since=0", b"")).clone();
    let steps: Vec<(u64, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["seq"].as_u64().unwrap(), e["status"].as_str().unwrap()))
        .collect();
    // staged and written in one call, the change is its write alone
    assert_eq!(steps, [(1, "inspect"), (2, "applied")]);
}

// Two servers on one project share what the ledger cannot carry: one agent's looks and the parts of its
// write reach the other server's timeline, and the write lands there once - not again from the ledger.
#[test]
fn servers_on_one_project_share_their_steps() {
    let (dir, mine) = scratch("feed", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    let theirs = RwLock::new(MapState::build(&dir.0).unwrap());
    let events = || json_of(&route(&mine, "GET", "/vis/events?since=0", b"")).clone();
    events();
    tool(&theirs, "references", json!({"symbol": "charge"}));
    let (err, out) = tool(
        &theirs,
        "edit_text",
        json!({"path": "src/pay.rs", "old": "    n\n}\n", "new": "    fee(n)\n}\n\npub fn fee(n: i32) -> i32 {\n    n / 100\n}\n", "apply": true}),
    );
    assert!(!err, "{out}");
    tool(&mine, "refresh", json!({}));
    let all = events();
    let steps: Vec<(&str, &str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["status"].as_str().unwrap(), e["tool"].as_str().unwrap(), e["focus"]["name"].as_str().unwrap_or("-")))
        .collect();
    assert_eq!(steps, [("inspect", "references", "charge"), ("applied", "edit_text", "fee"), ("applied", "edit_text", "charge")]);
}

// An agent's reads land on the timeline as looks at what they named (a definition, a file), the same
// look once; a page reading for itself is no agent looking.
#[test]
fn an_agents_reads_land_on_the_timeline_as_looks() {
    let (_dir, state) = scratch(
        "looks",
        &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n\npub fn refund(n: i32) -> i32 {\n    charge(-n)\n}\n")],
    );
    let events = || json_of(&route(&state, "GET", "/vis/events?since=0", b"")).clone();
    events();
    tool(&state, "references", json!({"symbol": "charge"}));
    tool(&state, "references", json!({"symbol": "charge"}));
    tool(&state, "file", json!({"path": "src/pay.rs"}));
    let page = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "file", "arguments": {"path": "src/pay.rs"}}});
    mcp_handle_from(&state, &page, true);
    let all = events();
    let looks: Vec<(&str, &str, &str)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["status"].as_str().unwrap(), e["intent"][0].as_str().unwrap(), e["focus"]["level"].as_str().unwrap()))
        .collect();
    assert_eq!(looks, [("inspect", "references charge", "flow"), ("inspect", "file src/pay.rs", "code")]);
    assert_eq!(all["events"][0]["focus"]["name"], "charge");
    let marked: Vec<&str> = all["events"][0]["functions"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(marked, ["charge", "refund"]);
}

// a change must say why or it is refused - its intent is its subtitle - and a read's why goes on its look
#[test]
fn a_change_says_why_and_a_read_may() {
    let (_dir, state) = scratch("why", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    let raw = |args: Value| {
        let v = mcp_handle(&state, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "edit_text", "arguments": args}})).unwrap();
        (v["result"]["isError"].as_bool().unwrap_or(false), v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
    };
    for args in [json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n"}), json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "intent": "  "})] {
        let (err, out) = raw(args);
        assert!(err && out.contains("missing `intent`"), "{out}");
    }
    let (err, out) = raw(json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "intent": "charge one more"}));
    assert!(!err, "{out}");
    let required = mcp_tools(&state)["tools"].as_array().unwrap().iter().filter(|t| t["inputSchema"]["required"].as_array().unwrap().iter().any(|r| r == "intent")).count();
    assert_eq!(required, ccc_edit::extension::STAGING.len());

    let events = || json_of(&route(&state, "GET", "/vis/events?since=0", b"")).clone();
    events();
    let (err, out) = tool(&state, "find", json!({"query": "charge", "why": "where is the charge made"}));
    assert!(!err, "{out}");
    let all = events();
    let look = all["events"].as_array().unwrap().iter().find(|e| e["status"] == "inspect").cloned().unwrap();
    assert_eq!(look["why"], "where is the charge made");
}
