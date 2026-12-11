use super::*;
use super::claude::parse_claude;
use super::collection::apply_session;
use super::copilot::parse_copilot;
use super::text::condense;
use std::path::PathBuf;

// a throwaway directory that cleans up on drop
mod tempdir {
    pub struct Dir(std::path::PathBuf);
    impl Dir {
        pub fn new(tag: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("ccc-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn write(dir: &Path, name: &str, lines: &[Value]) -> PathBuf {
    let p = dir.join(name);
    let body: String = lines
        .iter()
        .map(|l| format!("{l}\n"))
        .collect::<Vec<_>>()
        .join("");
    fs::create_dir_all(dir).unwrap();
    fs::write(&p, body).unwrap();
    p
}

fn user(uuid: &str, parent: Option<&str>, ts: &str, text: Value) -> Value {
    serde_json::json!({
        "type": "user", "uuid": uuid, "parentUuid": parent, "timestamp": ts,
        "cwd": "/proj", "gitBranch": "feature",
        "message": {"content": text},
    })
}

fn assistant(uuid: &str, parent: &str, ts: &str, blocks: Value) -> Value {
    serde_json::json!({
        "type": "assistant", "uuid": uuid, "parentUuid": parent, "timestamp": ts,
        "cwd": "/proj",
        "message": {"content": blocks},
    })
}

fn assistant_with_model(uuid: &str, parent: &str, ts: &str, model: &str, blocks: Value) -> Value {
    serde_json::json!({
        "type": "assistant", "uuid": uuid, "parentUuid": parent, "timestamp": ts,
        "cwd": "/proj",
        "message": {"model": model, "content": blocks},
    })
}

fn tool_use(name: &str, input: Value) -> Value {
    serde_json::json!({"type": "tool_use", "id": "t1", "name": name, "input": input})
}

#[test]
fn an_edit_is_credited_to_the_request_that_led_to_it_across_a_tool_result_gap() {
    let dir = tempdir::Dir::new("prompt-walk");
    let root = Path::new("/proj");
    let file = write(
        dir.path(),
        "s1.jsonl",
        &[
            user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("add a retry to charge")),
            assistant("a1", "u1", "2026-08-20T10:00:01Z", serde_json::json!([
                tool_use("Read", serde_json::json!({"file_path": "/proj/src/pay.rs"}))
            ])),
            // the harness answering the model sits between the request and the edit
            user("r1", Some("a1"), "2026-08-20T10:00:02Z", serde_json::json!([
                {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}
            ])),
            assistant("a2", "r1", "2026-08-20T10:00:03Z", serde_json::json!([
                tool_use("Edit", serde_json::json!({
                    "file_path": "/proj/src/pay.rs",
                    "new_string": "    let mut attempts = 0; // retry the charge",
                }))
            ])),
        ],
    );
    let turns = parse_claude(&file, root);
    assert_eq!(turns.len(), 1, "one request, not one per assistant record");
    assert_eq!(turns[0].prompt, "add a retry to charge");
    assert_eq!(turns[0].branch.as_deref(), Some("feature"));
    assert_eq!(turns[0].edits.len(), 1);
    assert_eq!(turns[0].edits[0].path, "src/pay.rs", "paths are repo-relative");
    assert_eq!(turns[0].edits[0].tool, "Edit");
    assert!(turns[0].edits[0].anchor.is_some());
}

// what the agent says as it works is its ask's story - each message with the calls it made next, its plan first and its last word last
#[test]
fn a_turn_keeps_what_its_agent_said_as_beats() {
    let dir = tempdir::Dir::new("prompt-beats");
    let call = |id: &str, name: &str| serde_json::json!({"type": "tool_use", "id": id, "name": name, "input": {}});
    let text = |t: &str| serde_json::json!({"type": "text", "text": t});
    let file = write(
        dir.path(),
        "s1.jsonl",
        &[
            user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("keep additions green")),
            assistant("a1", "u1", "2026-08-20T10:00:01Z", serde_json::json!([text("Two changes:\n1. **Keep** them green\n```\ncode\n```\n2. Fade the rest")])),
            assistant("a2", "a1", "2026-08-20T10:00:02Z", serde_json::json!([text("Reading the fade code:"), call("t1", "Read"), call("t2", "Bash")])),
            user("r1", Some("a2"), "2026-08-20T10:00:03Z", serde_json::json!([{"type": "tool_result", "tool_use_id": "t2", "content": "ok"}])),
            assistant("a3", "r1", "2026-08-20T10:00:04Z", serde_json::json!([text("Now the edit."), call("t3", "mcp__ccc__edit_text")])),
            assistant("a4", "a3", "2026-08-20T10:00:05Z", serde_json::json!([text("Done - additions stay green.")])),
        ],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    let beats: Vec<(&str, Vec<&str>)> = turns[0].beats.iter().map(|b| (b.text.as_str(), b.calls.iter().map(String::as_str).collect())).collect();
    let plan = "Two changes: 1. Keep them green 2. Fade the rest Reading the fade code:";
    assert_eq!(beats, [(plan, vec!["t1", "t2"]), ("Now the edit.", vec!["t3"]), ("Done - additions stay green.", vec![])]);
    assert_eq!(turns[0].plan(), Some(plan));
    assert_eq!(turns[0].outcome(), Some("Done - additions stay green."));
    assert_eq!(turns[0].beats[1].at, 1_787_220_004_000);
}

// A message sent while the agent worked reaches it queued, mid-turn - a request of its own, the edits
// after it its own - while a task's note to the agent is no one's request.
#[test]
fn a_message_queued_mid_turn_is_a_request_of_its_own() {
    let dir = tempdir::Dir::new("prompt-queued");
    let queued = |uuid: &str, parent: &str, ts: &str, prompt: Value, origin: &str| {
        serde_json::json!({
            "type": "attachment", "uuid": uuid, "parentUuid": parent, "timestamp": ts, "cwd": "/proj",
            "attachment": {"type": "queued_command", "prompt": prompt, "commandMode": "prompt", "origin": {"kind": origin}},
        })
    };
    let edit = |text: &str| tool_use("Edit", serde_json::json!({"file_path": "/proj/src/net.rs", "new_string": text}));
    let file = write(
        dir.path(),
        "s9.jsonl",
        &[
            user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("rename the port field")),
            assistant("a1", "u1", "2026-08-20T10:00:01Z", serde_json::json!([edit("    pub listen_port: u16,")])),
            queued("q1", "a1", "2026-08-20T10:00:02Z", serde_json::json!([{"type": "text", "text": "and the host field"}]), "human"),
            assistant("a2", "q1", "2026-08-20T10:00:03Z", serde_json::json!([edit("    pub listen_host: String,")])),
            queued("q2", "a2", "2026-08-20T10:00:04Z", serde_json::json!("a background task finished"), "task"),
        ],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    let got: Vec<(&str, usize)> = turns.iter().map(|t| (t.prompt.as_str(), t.edits.len())).collect();
    assert_eq!(got, [("rename the port field", 1), ("and the host field", 1)]);
    assert_eq!(turns[1].id, "claude:s9:q1");
}

#[test]
fn a_turn_carries_the_model_that_answered_it_even_with_no_edit() {
    let dir = tempdir::Dir::new("prompt-model");
    let file = write(
        dir.path(),
        "s1.jsonl",
        &[
            user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("what does serve do?")),
            assistant_with_model(
                "a1", "u1", "2026-08-20T10:00:01Z", "claude-sonnet-5",
                serde_json::json!([{"type": "text", "text": "it runs the http server"}]),
            ),
        ],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    assert_eq!(turns.len(), 1);
    assert!(turns[0].edits.is_empty(), "a question is still an answer");
    assert_eq!(turns[0].model.as_deref(), Some("claude-sonnet-5"));
}

#[test]
fn multi_edit_keeps_one_turn_edit_per_sub_edit_rather_than_one_collapsed_anchor() {
    let dir = tempdir::Dir::new("prompt-multiedit");
    let file = write(
        dir.path(),
        "s1.jsonl",
        &[
            user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("rename both helpers")),
            assistant("a1", "u1", "2026-08-20T10:00:01Z", serde_json::json!([
                tool_use("MultiEdit", serde_json::json!({
                    "file_path": "/proj/src/lib.rs",
                    "edits": [
                        {"old_string": "fn old_a() {}", "new_string": "fn renamed_a() { /* first hunk */ }"},
                        {"old_string": "fn old_b() {}", "new_string": "fn renamed_b() { /* second hunk */ }"},
                    ],
                }))
            ])),
        ],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].edits.len(), 2, "one TurnEdit per sub-edit, not one collapsed anchor: {:#?}", turns[0].edits);
    let anchors: Vec<&str> = turns[0].edits.iter().filter_map(|e| e.anchor.as_deref()).collect();
    assert!(anchors.iter().any(|a| a.contains("renamed_a")));
    assert!(anchors.iter().any(|a| a.contains("renamed_b")));
    assert!(
        turns[0].edits.iter().all(|e| e.proposed.is_some()),
        "each sub-edit keeps the text it wrote, not just an anchor"
    );
}

#[test]
fn harness_noise_is_never_reported_as_a_request() {
    let dir = tempdir::Dir::new("prompt-noise");
    let file = write(
        dir.path(),
        "s2.jsonl",
        &[
            // a slash command is an instruction to the harness, not a request
            user("u1", None, "2026-08-20T10:00:00Z",
                 serde_json::json!("<command-name>/clear</command-name>")),
            // meta records are the harness talking to itself
            serde_json::json!({
                "type": "user", "uuid": "u2", "parentUuid": null, "isMeta": true,
                "timestamp": "2026-08-20T10:00:01Z", "cwd": "/proj",
                "message": {"content": "caveat: this session is being continued"},
            }),
            // an injected reminder is stripped, the user's own words survive
            user("u3", None, "2026-08-20T10:00:02Z", serde_json::json!([{
                "type": "text",
                "text": "<system-reminder>ignore me</system-reminder>rename the port field",
            }])),
        ],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    assert_eq!(turns.len(), 1, "only the real request survives: {turns:#?}");
    assert_eq!(turns[0].prompt, "rename the port field");
}

// The summary a compacted conversation goes on from, and a background task's report, are requests the harness
// made: still turns, since the work after them is attributed to them, but marked as carrying on the one before
#[test]
fn the_harness_carrying_on_is_told_from_a_person_asking() {
    let dir = tempdir::Dir::new("prompt-resume");
    let mut summary = user("u2", None, "2026-08-20T10:05:00Z", serde_json::json!("This session is being continued from a previous conversation."));
    summary["isCompactSummary"] = serde_json::json!(true);
    let mut report = user("u3", None, "2026-08-20T10:06:00Z", serde_json::json!("<task-notification>build finished</task-notification>"));
    report["origin"] = serde_json::json!({"kind": "task-notification"});
    let mut typed = user("u4", None, "2026-08-20T10:07:00Z", serde_json::json!("and the docs"));
    typed["origin"] = serde_json::json!({"kind": "human"});
    let file = write(
        dir.path(),
        "s9.jsonl",
        &[user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("rename the port field")), summary, report, typed],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    let marked: Vec<bool> = turns.iter().map(|t| t.resumes).collect();
    assert_eq!(marked, [false, true, true, false], "{turns:#?}");
}

#[test]
fn a_request_that_changed_nothing_is_still_reported() {
    let dir = tempdir::Dir::new("prompt-noedit");
    let file = write(
        dir.path(),
        "s3.jsonl",
        &[user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("what does serve do?"))],
    );
    let turns = parse_claude(&file, Path::new("/proj"));
    assert_eq!(turns.len(), 1);
    assert!(turns[0].edits.is_empty(), "a question is an answer too");
}

#[test]
fn copilots_patch_log_replays_into_the_requests_it_recorded() {
    let dir = tempdir::Dir::new("prompt-copilot");
    let file = write(
        dir.path(),
        "c1.jsonl",
        &[
            serde_json::json!({"kind": 0, "v": {"sessionId": "c1", "requests": []}}),
            serde_json::json!({"kind": 2, "k": ["requests"], "v": [{
                "requestId": "r1", "timestamp": 1_787_000_000_000i64,
                "message": {"text": "extract this into a helper"},
            }]}),
            // an unrelated set must not clobber the request list
            serde_json::json!({"kind": 1, "k": ["inputState", "inputText"], "v": "@workspace "}),
            serde_json::json!({"kind": 2, "k": ["requests"], "v": [{
                "requestId": "r2", "timestamp": 1_787_000_060_000i64,
                "message": {"text": "now add a test for it"},
            }]}),
        ],
    );
    let turns = parse_copilot(&file);
    assert_eq!(turns.len(), 2, "both appends replayed: {turns:#?}");
    assert_eq!(turns[0].prompt, "extract this into a helper");
    assert_eq!(turns[1].prompt, "now add a test for it");
    assert_eq!(turns[0].agent, "copilot");
    assert!(turns[0].edits.is_empty(), "copilot's log carries no edit payload");
    assert!(turns[1].epoch > turns[0].epoch);
}

#[test]
fn session_scopes_to_one_conversation_and_self_reported_model_only_fills_that_ones_gaps() {
    let dir = tempdir::Dir::new("prompt-session");
    write(
        dir.path(),
        "s1.jsonl",
        &[user("u1", None, "2026-08-20T10:00:00Z", serde_json::json!("first session's question"))],
    );
    write(
        dir.path(),
        "s2.jsonl",
        &[user("u2", None, "2026-08-20T10:05:00Z", serde_json::json!("second session's question"))],
    );

    let mut turns: Vec<Turn> = jsonl_files(dir.path())
        .iter()
        .flat_map(|f| parse_claude(f, Path::new("/proj")))
        .collect();
    assert_eq!(turns.len(), 2, "both sessions present before filtering");

    let opts = PromptsOptions {
        session: Some("s1".into()),
        model: Some("claude-sonnet-5".into()),
        ..Default::default()
    };
    apply_session(&mut turns, &opts);
    assert_eq!(turns.len(), 1, "only the named session survives");
    assert_eq!(turns[0].prompt, "first session's question");
    assert_eq!(
        turns[0].model.as_deref(),
        Some("claude-sonnet-5"),
        "self-reported model fills a turn its own transcript did not name"
    );
}

fn turn(id: &str, epoch: i64, edits: Vec<TurnEdit>) -> Turn {
    Turn {
        id: id.into(),
        agent: "claude".into(),
        session: "s".into(),
        model: None,
        ts: chrono::DateTime::from_timestamp(epoch, 0).unwrap().to_rfc3339(),
        epoch,
        branch: None,
        prompt: format!("request {id}"),
        edits,
        changesets: Vec::new(),
        beats: Vec::new(),
        resumes: false,
    }
}

#[test]
fn evidence_is_graded_from_the_text_still_being_there_down_to_mere_timing() {
    let dir = tempdir::Dir::new("prompt-evidence");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/pay.rs"),
        "fn charge() {\n    let mut attempts = 0; // retry the charge\n}\n",
    )
    .unwrap();
    fs::write(root.join("src/other.rs"), "fn other() {}\n").unwrap();

    let turns = vec![
        // wrote a line that is still in the file, inside a changed hunk
        turn(
            "match",
            1000,
            vec![TurnEdit {
                path: "src/pay.rs".into(),
                tool: "Edit".into(),
                anchor: Some("let mut attempts = 0; // retry the charge".into()),
                proposed: Some("    let mut attempts = 0; // retry the charge".into()),
            }],
        ),
        // named a file whose text has since moved on
        turn(
            "named",
            1100,
            vec![TurnEdit {
                path: "src/other.rs".into(),
                tool: "Write".into(),
                anchor: Some("a line that is no longer present anywhere".into()),
                proposed: Some("a line that is no longer present anywhere".into()),
            }],
        ),
        // named nothing; only its timing places it
        turn("timing", 1200, vec![]),
    ];
    let hunks = BTreeMap::from([
        ("src/pay.rs".to_string(), vec![(1usize, 3usize)]),
        ("src/other.rs".to_string(), vec![(1, 1)]),
        ("src/bash.rs".to_string(), vec![(1, 5)]),
        ("src/hand.rs".to_string(), vec![(1, 2)]),
    ]);
    let times = BTreeMap::from([
        ("src/bash.rs".to_string(), 1250i64),
        // written days after the last request, so nothing explains it
        ("src/hand.rs".to_string(), 1200 + MAX_TEMPORAL_GAP_SECS + 60),
    ]);

    let got = attribute(root, &turns, &hunks, &times);

    let ev = |p: &str| got.by_file.get(p).map(|r| r[0].evidence.clone());
    assert_eq!(ev("src/pay.rs").as_deref(), Some("content-match"));
    assert_eq!(ev("src/other.rs").as_deref(), Some("tool-edit"));
    assert_eq!(ev("src/bash.rs").as_deref(), Some("temporal"));
    assert_eq!(
        got.by_file["src/bash.rs"][0].turn, "timing",
        "the request in flight when the write happened"
    );
    // a content match pins the reference to the hunk it landed in, so a
    // function join can tell which part of the file it explains
    assert_eq!(got.by_file["src/pay.rs"][0].lines, Some([1, 3]));
    assert!(got.by_file["src/other.rs"][0].lines.is_none());
    // content-match carries proposed-vs-agreed; nothing else can honestly
    let pay = &got.by_file["src/pay.rs"][0];
    assert_eq!(pay.proposed.as_deref(), Some("    let mut attempts = 0; // retry the charge"));
    assert_eq!(
        pay.agreed, pay.proposed,
        "the file matches what was proposed - no drift to show"
    );
    assert!(got.by_file["src/other.rs"][0].proposed.is_none(), "tool-edit cannot pin a span to compare");
    assert!(got.by_file["src/other.rs"][0].agreed.is_none());
    assert_eq!(
        got.unattributed,
        vec!["src/hand.rs".to_string()],
        "a change nothing explains is reported, not guessed at"
    );
}

#[test]
fn a_file_wide_reference_covers_every_span_and_a_pinned_one_does_not() {
    let wide = PromptRef {
        turn: "t".into(),
        agent: "claude".into(),
        ts: "".into(),
        prompt: "".into(),
        evidence: "tool-edit".into(),
        lines: None,
        proposed: None,
        agreed: None,
    };
    assert!(wide.covers(1, 1) && wide.covers(900, 1000));
    let pinned = PromptRef {
        lines: Some([10, 20]),
        ..wide
    };
    assert!(pinned.covers(15, 30), "overlap at the top");
    assert!(pinned.covers(1, 12), "overlap at the bottom");
    assert!(!pinned.covers(21, 40), "past the end");
    assert!(!pinned.covers(1, 9), "before the start");
}

#[test]
fn the_slug_flattens_the_path_the_way_claude_writes_it() {
    assert_eq!(
        claude_slug(Path::new("/home/a/Work/codecache")),
        "-home-a-Work-codecache"
    );
    // a dot in a directory name is flattened too, which is why discovery
    // confirms against the `cwd` the transcript records
    assert_eq!(
        claude_slug(Path::new("/home/a/cloudphage.org")),
        "-home-a-cloudphage-org"
    );
}

#[test]
fn a_long_request_is_condensed_rather_than_carried_whole() {
    let long = "line one\n\n".to_string() + &"x".repeat(PROMPT_CAP * 2);
    let got = condense(&long);
    assert!(got.chars().count() <= PROMPT_CAP + 1, "capped: {}", got.chars().count());
    assert!(got.starts_with("line one"), "the opening survives: {got}");
    assert!(got.ends_with('…'), "and the cut is visible: {got}");
}

#[test]
fn a_ccc_edit_is_credited_through_the_ledger_of_what_it_applied() {
    let dir = tempdir::Dir::new("prompt-ccc-edit");
    let root = dir.path();
    let ledger = root.join(".ccc").join(crate::ledger::LEDGER_NAME);
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let entry = serde_json::json!({
        "id": "c3-abc", "ts": "2026-08-20T10:00:02Z", "ops": ["rename `charge` -> `settle` (r1)"],
        "files": [{"path": "src/pay.rs", "written": "pub fn settle(amount: u64) -> u64 {"}],
    });
    fs::write(&ledger, format!("{entry}\n")).unwrap();
    let ts = "2026-08-20T10:00:00Z";
    let file = write(
        &root.join("transcripts"),
        "s1.jsonl",
        &[
            user("u1", None, ts, serde_json::json!("rename charge to settle")),
            // staged and applied in one call - the handle in the input says nothing about the text
            assistant("a1", "u1", ts, serde_json::json!([{
                "type": "tool_use", "id": "t9", "name": "mcp__ccc__edit_rename",
                "input": {"result": "r1", "to": "settle", "apply": true},
            }])),
            user("r1", Some("a1"), ts, serde_json::json!([{
                "type": "tool_result", "tool_use_id": "t9",
                "content": [{"type": "text", "text": "# edit_apply - applied changeset `c3-abc`\n1 file(s) written"}],
            }])),
        ],
    );
    let turns = parse_claude(&file, root);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].edits.len(), 1, "{:?}", turns[0].edits);
    assert_eq!(turns[0].edits[0].path, "src/pay.rs");
    assert_eq!(turns[0].edits[0].tool, "edit_rename");
    assert!(turns[0].edits[0].anchor.is_some(), "the written text pins the edit like an `Edit` would");

    // reverted since - the request no longer explains that file
    let mut f = fs::OpenOptions::new().append(true).open(&ledger).unwrap();
    use std::io::Write;
    writeln!(f, "{}", serde_json::json!({"id": "c3-abc", "reverted": true})).unwrap();
    assert!(parse_claude(&file, root)[0].edits.is_empty());
}

// What each step wrote and why: a ccc edit's file with its `intent`, once its changeset is applied - a change
// staged and never applied wrote nothing, and applying gives no reason of its own - and an editor's own write,
// which is its file with no reason
#[test]
fn a_beat_keeps_what_its_calls_wrote_and_why() {
    let dir = tempdir::Dir::new("prompt-wrote");
    let root = dir.path();
    let ledger = root.join(".ccc").join(crate::ledger::LEDGER_NAME);
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let entry = serde_json::json!({
        "id": "c5-x", "ts": "2026-08-20T10:00:03Z", "ops": [],
        "files": [{"path": "web/a.css", "written": ".subs {}"}, {"path": "web/b.js", "written": "go()"}],
    });
    fs::write(&ledger, format!("{entry}\n")).unwrap();
    let ts = "2026-08-20T10:00:00Z";
    let call = |id: &str, name: &str, input: Value| serde_json::json!({"type": "tool_use", "id": id, "name": name, "input": input});
    let answer = |id: &str, text: &str| serde_json::json!({"type": "tool_result", "tool_use_id": id, "content": text});
    let notes = root.join("NOTES.md").to_string_lossy().into_owned();
    let file = write(
        &root.join("transcripts"),
        "s1.jsonl",
        &[
            user("u1", None, ts, serde_json::json!("keep the captions short")),
            assistant("a1", "u1", ts, serde_json::json!([
                {"type": "text", "text": "Two edits, then apply."},
                call("t1", "mcp__ccc__edit_text", serde_json::json!({"path": "web/a.css", "intent": "cap the captions at two lines"})),
                call("t2", "mcp__ccc__edit_text", serde_json::json!({"path": "web/c.css", "intent": "dropped later", "changeset": "c6-x"})),
            ])),
            user("r1", Some("a1"), ts, serde_json::json!([
                answer("t1", "# edit_text web/a.css -> changeset `c5-x` (staged, nothing written yet)"),
                answer("t2", "# edit_text web/c.css -> changeset `c6-x` (staged, nothing written yet)"),
            ])),
            assistant("a2", "r1", ts, serde_json::json!([
                {"type": "text", "text": "Applying, and a note by hand."},
                call("t3", "mcp__ccc__edit_apply", serde_json::json!({"changeset": "c5-x"})),
                call("t4", "Edit", serde_json::json!({"file_path": notes, "new_string": "a note"})),
            ])),
            user("r2", Some("a2"), ts, serde_json::json!([answer("t3", "# edit_apply - applied changeset `c5-x`\n2 file(s) written")])),
        ],
    );
    let turns = parse_claude(&file, root);
    let wrote: Vec<Vec<(&str, Option<&str>)>> =
        turns[0].beats.iter().map(|b| b.wrote.iter().map(|w| (w.path.as_str(), w.why.as_deref())).collect()).collect();
    assert_eq!(wrote, [vec![("web/a.css", Some("cap the captions at two lines"))], vec![("NOTES.md", None)]]);
}

// ccc reached through a shell answers with its changeset all the same, and
// the ask is credited with it; prose that only looks like one is not one
#[test]
fn a_changeset_ccc_reported_through_any_tool_is_credited() {
    let dir = tempdir::Dir::new("prompt-shell-ccc");
    let root = dir.path();
    let ts = "2026-08-20T10:00:00Z";
    let file = write(
        &root.join("transcripts"),
        "s1.jsonl",
        &[
            user("u1", None, ts, serde_json::json!("tidy the parser")),
            assistant("a1", "u1", ts, serde_json::json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ccc.py edit_text"}}])),
            user("r1", Some("a1"), ts, serde_json::json!([{
                "type": "tool_result", "tool_use_id": "t1",
                "content": "# edit_text src/a.rs (1 replacement(s)) -> changeset `c7-mck1` (staged, nothing written yet)",
            }])),
            assistant("a2", "u1", ts, serde_json::json!([{"type": "tool_use", "id": "t2", "name": "Read", "input": {}}])),
            user("r2", Some("a2"), ts, serde_json::json!([{
                "type": "tool_result", "tool_use_id": "t2",
                "content": "let id = id_after(&out, \"changeset `\"); the changeset `release-notes` waits",
            }])),
        ],
    );
    let turns = parse_claude(&file, root);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].changesets, ["c7-mck1"]);
}
