use super::*;

#[test]
fn the_prompts_tool_validates_agent_and_takes_the_direct_pipeline_when_scoped() {
    let state = RwLock::new(fixture());
    let call = |args: Value| -> (bool, String) {
        let v = mcp_handle(
            &state,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
                    "params": {"name": "prompts", "arguments": args}}),
        )
        .unwrap();
        (
            v["result"]["isError"].as_bool().unwrap_or(false),
            v["result"]["content"][0]["text"].as_str().unwrap().to_string(),
        )
    };

    let (err, out) = call(json!({"agent": "chatgpt"}));
    assert!(err, "an unknown agent must be rejected: {out}");
    assert!(out.contains("claude") && out.contains("copilot"), "{out}");

    // the fixture has no git repo, so both the cached path (no args) and
    // the direct pipeline `session` takes must explain themselves the
    // same way rather than one of them panicking or rendering empty
    let (err, unscoped) = call(json!({}));
    assert!(!err, "{unscoped}");
    assert!(unscoped.contains("unavailable"), "{unscoped}");
    let (err, scoped) = call(json!({"session": "no-such-session", "agent": "claude"}));
    assert!(!err, "{scoped}");
    assert!(scoped.contains("unavailable"), "{scoped}");
}

#[test]
fn the_pr_summary_tool_validates_agent_and_reports_when_the_change_set_is_unavailable() {
    let state = RwLock::new(fixture());
    let call = |args: Value| -> (bool, String) {
        let v = mcp_handle(
            &state,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
                    "params": {"name": "pr_summary", "arguments": args}}),
        )
        .unwrap();
        (
            v["result"]["isError"].as_bool().unwrap_or(false),
            v["result"]["content"][0]["text"].as_str().unwrap().to_string(),
        )
    };

    let (err, out) = call(json!({"agent": "chatgpt"}));
    assert!(err, "an unknown agent must be rejected: {out}");
    assert!(out.contains("claude") && out.contains("copilot"), "{out}");

    // the fixture has no git repo, so this must say so gracefully, the
    // same as `prompts` - isError is for malformed input only
    let (err, out) = call(json!({"session": "s", "agent": "claude"}));
    assert!(!err, "{out}");
    assert!(out.contains("unavailable"), "{out}");
}

// the observed section shows the selection asked for, and says when a cover was only found greedily
#[test]
fn test_triggers_render_the_observed_selection_asked_for() {
    let fixture = |name: &str, calls: Value| {
        json!({"fixture": name, "file": "tests/test_api.py", "line": 3, "kind": "integration", "covers": ["Fee"],
               "ran": [{"function": "Fee", "file": "svc/a.go", "calls": calls}], "changed": false})
    };
    let v = json!({
        "available": true,
        "counts": {"changed_functions": 2},
        "observed": {
            "records": 4,
            "sources": [".ccc/observed"],
            "observed_functions": 1,
            "safe": {"fixtures": [fixture("test_refund", json!(2)), fixture("test_soak", json!(400))], "cost": 458000, "exact": true,
                     "commands": [{"language": "python", "command": "pytest -k \"test_refund or test_soak\"", "selects": 2, "caveat": ""}]},
            "minimal": {"fixtures": [fixture("test_refund", Value::Null)], "cost": 8000, "exact": false, "commands": []},
            "unobserved": [{"file": "svc/a.go", "function": "Spare"}],
            "errors": [],
        },
    });
    let page = Page::from(&json!({}), 25);
    let safe = md_triggers(&v, &json!({}), None, page);
    assert!(safe.contains("## observed - safe") && safe.contains("test_soak"), "{safe}");
    assert!(safe.contains("$ pytest -k \"test_refund or test_soak\""), "{safe}");
    assert!(safe.contains("1 changed function(s) no recorded fixture ran"), "{safe}");
    assert!(safe.contains("test_soak - ran Fee ×400") && safe.contains("test_refund - ran Fee ×2"), "{safe}");
    let minimal = md_triggers(&v, &json!({}), Some("minimal"), page);
    assert!(minimal.contains("## observed - minimal") && !minimal.contains("test_soak"), "{minimal}");
    assert!(minimal.contains("found greedily"), "{minimal}");
    // a probe that does not count leaves the bare name
    assert!(minimal.contains("test_refund - ran Fee\n"), "{minimal}");
    // a report without records has no observed section at all
    let plain = md_triggers(&json!({"available": true}), &json!({}), None, page);
    assert!(!plain.contains("observed"), "{plain}");
}

// What is said rather than run gets its own lists, an untraced change says the run list is incomplete, and
// a language no runner selects by name gets a reason in place of a command
#[test]
fn test_triggers_say_what_is_not_run_and_when_the_list_is_incomplete() {
    let v = json!({
        "available": true,
        "complete": false,
        "counts": {"unmapped": 2, "uncertain": 1, "unattributed": 1, "tests_to_run": 1},
        "run": [{"test": "test_full", "owner": "TestRefund", "file": "tests/test_api.py", "line": 9, "distance": 0,
                 "reason": "it changed"}],
        "uncertain": [{"test": "joins", "file": "tests/sep_test.rs", "line": 2,
                       "reason": "its call may reach join or another definition answering to the same name"}],
        "unattributed": [{"file": "tests/test_smoke.py", "line": 3, "covers": ["charge"]}],
        "unmapped": [
            {"kind": "definition", "file": "src/money.rs", "name": "FEE", "definition": "const", "lines": [3, 3]},
            {"kind": "file", "file": "NOTES.txt", "status": "added"},
        ],
        "commands": [{"language": "c", "command": null, "selects": 2,
                      "reason": "C tests run from the executable that registers them"}],
    });
    let page = Page::from(&json!({}), 25);
    let out = md_triggers(&v, &json!({}), None, page);
    assert!(out.contains("INCOMPLETE: the run list may miss tests - 2 change(s) nothing traces, 1 test(s)"), "{out}");
    assert!(out.contains("tests/test_api.py:9 TestRefund.test_full - it changed"), "{out}");
    assert!(out.contains("## uncertain") && out.contains("joins - its call may reach join"), "{out}");
    assert!(out.contains("tests/test_smoke.py:3 the file's top level reaches charge"), "{out}");
    assert!(out.contains("src/money.rs:3 const FEE") && out.contains("NOTES.txt added file the map does not read"), "{out}");
    assert!(out.contains("(no command for c 2 test(s): C tests run"), "{out}");
    let whole = md_triggers(&json!({"available": true, "complete": true}), &json!({}), None, page);
    assert!(!whole.contains("INCOMPLETE"), "{whole}");
}

// Each changed function reads as its coverage label says: an empty `tested_by` is not "untested" when the
// function is reached through its callers, or only by test code naming no test
#[test]
fn changes_render_each_function_by_its_coverage_label() {
    let f = |function: &str, extra: Value| {
        let mut v = json!({"file": "src/a.rs", "lines": [1, 2], "function": function, "services": [], "tested_by": []});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    let v = json!({
        "available": true,
        "counts": {"unattributed": 1, "uncertain": 1, "unresolved_test_calls": 3},
        "changed_functions": [
            f("reached", json!({"coverage": "reachable", "distance": 1, "reached_via": ["charge"],
                                "reached_by": [{"test": "charges"}]})),
            f("setup", json!({"coverage": "unattributed",
                              "unattributed": [{"file": "tests/test_smoke.py", "line": 3}]})),
            f("sep", json!({"coverage": "uncertain", "maybe_tested_by": [{"test": "joins"}]})),
            f("lost", json!({"coverage": "untested"})),
        ],
    });
    let out = md_changes(&v, Page::from(&json!({}), 25));
    assert!(out.contains("0 untested, 1 unattributed, 1 uncertain"), "{out}");
    assert!(out.contains("3 test call(s) name nothing the map holds"), "{out}");
    assert!(out.contains("reached [] reachable: 1 call(s) below charge - by charges"), "{out}");
    assert!(out.contains("setup [] UNATTRIBUTED: test code naming no test reaches it - top level of tests/test_smoke.py:3"), "{out}");
    assert!(out.contains("sep [] UNCERTAIN: a call that may reach another definition, from joins"), "{out}");
    assert!(out.contains("lost [] UNTESTED"), "{out}");
}

// Call every analysis tool the way an agent would: each renders as markdown rather than raw JSON,
// and a list it cannot fit says how to get the rest.
#[test]
fn analysis_tools_render_markdown_and_page_rather_than_truncate() {
    let state = RwLock::new(fixture());
    let call = |name: &str, args: Value| -> (bool, String) {
        let v = mcp_handle(
            &state,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}),
        )
        .unwrap();
        (
            v["result"]["isError"].as_bool().unwrap_or(false),
            v["result"]["content"][0]["text"].as_str().unwrap().to_string(),
        )
    };

    // The fixture has no git repo, so the two git-relative tools must
    // explain themselves instead of rendering an empty list.
    for name in ["changes", "test_triggers"] {
        let (err, out) = call(name, json!({}));
        assert!(!err, "{name}: {out}");
        assert!(out.contains("unavailable"), "{name}: {out}");
        assert!(out.contains("fetch-depth"), "{name} must say how to fix it: {out}");
    }

    // The other four work off the map alone.
    for name in ["test_targets", "lints", "hot", "services"] {
        let (err, out) = call(name, json!({}));
        assert!(!err, "{name}: {out}");
        assert!(out.starts_with('#'), "{name} is not markdown: {out}");
        assert!(!out.contains("\":"), "{name} leaked raw JSON: {out}");
    }

    // Paging: a window smaller than the list says how to reach the rest,
    // and `offset` actually moves it.
    let (_, first) = call("test_targets", json!({"limit": 1}));
    assert!(first.contains("showing 1-1 of"), "{first}");
    assert!(first.contains("pass offset=1"), "{first}");
    let (_, second) = call("test_targets", json!({"limit": 1, "offset": 1}));
    assert!(second.contains("showing 2-2 of"), "{second}");
    assert_ne!(
        first, second,
        "offset returned the same window - paging is not wired up"
    );

    // A filter that matches nothing must not read as "nothing to report".
    let (err, out) = call("lints", json!({"rule": "no-such-rule"}));
    assert!(err, "an unknown rule silently returned findings: {out}");
    assert!(out.contains("expected one of"), "{out}");
    let (err, out) = call("hot", json!({"view": "no-such-view"}));
    assert!(err, "an unknown view silently returned rows: {out}");
    assert!(out.contains("expected one of"), "{out}");

    // A rule that exists but has no hits is a real, empty answer.
    let (err, out) = call("lints", json!({"rule": "leak-risk"}));
    assert!(!err, "{out}");
    assert!(out.contains("leak-risk"), "the rule's limits travel with it: {out}");
}

// Six tools over one analysis pass: computing it per call would repeat the
// whole graph build each time.
#[test]
fn the_analysis_is_computed_once_per_generation_and_base() {
    let map = fixture();
    let first = map.analysis(None);
    let again = map.analysis(None);
    assert!(Arc::ptr_eq(&first, &again), "the analysis was recomputed");

    // a different base is a different question
    let other = map.analysis(Some("HEAD~1"));
    assert!(!Arc::ptr_eq(&first, &other));

    // and a rescan must not serve the previous map's analysis
    let mut map = map;
    map.ts = "later".into();
    map.invalidate();
    assert!(!Arc::ptr_eq(&first, &map.analysis(None)));
}

#[test]
fn the_dependency_delta_needs_no_flag() {
    let state = RwLock::new(fixture());
    let names = |v: &Value| -> Vec<String> {
        v["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(names(&mcp_tools(&state)).contains(&"deps".to_string()));
    assert!(names(&mcp_tools(&state)).contains(&"dependencies".to_string()));
    assert_ne!(route(&state, "GET", "/deps.json", b"").status, 404);
}

// there is no insights page; the payload answers whether or not the
// visualiser is served
#[test]
fn the_insights_payload_answers_with_the_html_ui_off() {
    let state = RwLock::new(fixture());
    state.write().unwrap().html = false;

    let data = route(&state, "GET", "/insights.json", b"");
    assert_eq!(data.status, 200);
    let v = json_of(&data);
    assert_eq!(v["schema"], crate::insights::SCHEMA);
    // the fixture's cross-file call resolves, so the graph is not empty
    assert!(v["totals"]["functions"].as_u64().unwrap() >= 5);
    assert!(v["totals"]["edges"].as_u64().unwrap() >= 1);
    // every section the extension and the tools read is there
    for key in ["flame", "hot", "services", "lints", "languages"] {
        assert!(!v[key].is_null(), "insights payload missing {key}");
    }
    // findings never ship without their caveat
    assert!(v["lints"]["note"].as_str().unwrap().contains("heuristics"));
    // the payload says how long the analysis took, beside when it ran
    assert!(v["took_ns"].as_u64().unwrap() > 0);
    assert!(!v["generated"].as_str().unwrap().is_empty());
    // the flame view is grouped, so per-service trees have somewhere to go
    assert!(!v["flame"]["groups"].as_array().unwrap().is_empty());
}
