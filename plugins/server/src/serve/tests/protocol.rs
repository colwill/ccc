use super::*;

#[test]
fn mcp_results_are_markdown_not_json() {
    let state = RwLock::new(fixture());
    let call = |name: &str, args: Value| -> String {
        let v = mcp_handle(
            &state,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}),
        )
        .unwrap();
        assert_eq!(v["result"]["isError"], false);
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let idx = call("index", json!({}));
    assert!(idx.starts_with('#'), "{idx}");
    assert!(!idx.contains("\"path\":"), "still JSON: {idx}");
    assert!(idx.contains("| lib/money.rs | rust |"), "{idx}");

    let deps = call("dependencies", json!({}));
    assert!(deps.contains("api/main.rs -> lib/money.rs: charge"), "{deps}");

    let refs = call("references", json!({"symbol": "charge"}));
    assert!(refs.contains("## definitions"), "{refs}");
    assert!(refs.contains("lib/money.rs:4"), "{refs}");

    // markdown renders the same facts for a fraction of the JSON cost (the
    // table header is fixed overhead, so the margin widens with file count)
    let as_json = serde_json::to_string_pretty(&q_index(&fixture(), None)).unwrap();
    assert!(
        idx.len() * 3 < as_json.len() * 2,
        "markdown {} vs json {}",
        idx.len(),
        as_json.len()
    );
}

#[test]
fn file_tool_returns_one_representation_per_call() {
    let state = RwLock::new(fixture());
    let call = |args: Value| -> String {
        let v = mcp_handle(
            &state,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
                    "params": {"name": "file", "arguments": args}}),
        )
        .unwrap();
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // default: the rendered .ccc markdown, nothing else
    let md = call(json!({"path": "lib/money.rs"}));
    assert!(md.contains("# source: lib/money.rs [rust]"), "{md}");
    assert!(!md.contains("## funcs (line:col"), "{md}");

    // structured: spans and the call graph, without restating the markdown
    let st = call(json!({"path": "lib/money.rs", "structured": true}));
    assert!(st.contains("## funcs (line:col name -> ret)"), "{st}");
    assert!(st.contains("span"), "{st}");
    assert!(!st.contains("# source:"), "{st}");

    // neither ships both halves the way the old JSON result did
    let both = serde_json::to_string_pretty(&q_file(&fixture(), "lib/money.rs").unwrap())
        .unwrap()
        .len();
    assert!(md.len() < both / 2, "markdown {} vs json {both}", md.len());
    assert!(st.len() < both / 2, "structured {} vs json {both}", st.len());
}

#[test]
fn mcp_initialize_negotiates_version() {
    let state = RwLock::new(fixture());
    let known = mcp_initialize(&state, &json!({"protocolVersion": "2024-11-05"}));
    assert_eq!(known["protocolVersion"], "2024-11-05");
    let unknown = mcp_initialize(&state, &json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(unknown["protocolVersion"], MCP_LATEST);
    assert_eq!(known["serverInfo"]["name"], "ccc");
}

#[test]
fn the_instructions_cover_search_editing_and_every_tool() {
    let state = RwLock::new(fixture());
    let text = mcp_initialize(&state, &json!({}))["instructions"]
        .as_str()
        .unwrap()
        .to_string();
    // the two rules a caller has to get right
    assert!(text.contains("SEARCHING - always start here"), "{text}");
    assert!(text.contains("EDITING - ccc is the only writer in this project"), "{text}");
    // the agent's own write tools are named, so the rule cannot be read around
    for own in ["Edit", "Write", "MultiEdit", "NotebookEdit", "sed -i"] {
        assert!(text.contains(own), "instructions never rule out {own}");
    }
    for t in mcp_tools(&state)["tools"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        assert!(
            text.contains(&format!("`{name}`")),
            "instructions never mention `{name}`"
        );
    }
}

#[test]
fn mcp_lifecycle_and_tools() {
    let state = RwLock::new(fixture());
    assert!(mcp_handle(
        &state,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .is_none());
    // ping
    let pong = mcp_handle(&state, &json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
        .unwrap();
    assert_eq!(pong["result"], json!({}));
    let list = mcp_handle(
        &state,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .unwrap();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "index", // the map
            "find",
            "references",
            "dependencies",
            "vulnerabilities",
            "deps",
            "security",
            "file",
            "notes",
            "refresh",
            "changes",
            "prompts",
            "test_triggers",
            "test_targets",
            "lints",
            "hot",
            "services",
            "edit_rename", // the only writers
            "edit_replace",
            "edit_delete",
            "edit_insert",
            "edit_text",
            "edit_move",
            "edit_apply",
            "edit_discard",
            "edit_revert",
            "pr_summary", // the agents plugin's
            "search",
            "violations",
        ]
    );
    // a client can tell the writers from the readers without knowing the names
    for t in list["result"]["tools"].as_array().unwrap() {
        let writes = t["name"].as_str().unwrap().starts_with("edit_");
        assert_eq!(t["annotations"]["readOnlyHint"], !writes, "{}", t["name"]);
    }
    // tools/call find
    let call = mcp_handle(
        &state,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": "find", "arguments": {"query": "charge"}}}),
    )
    .unwrap();
    assert_eq!(call["result"]["isError"], false);
    assert!(call["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("lib/money.rs"));
    // an unknown symbol is a successful answer with zero hits and the
    // guidance to carry on; isError is for malformed input only
    let miss = mcp_handle(
        &state,
        &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {"name": "references", "arguments": {"symbol": "ghost"}}}),
    )
    .unwrap();
    assert_eq!(miss["result"]["isError"], false);
    let text = miss["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("0 definition(s), 0 reference(s)"));
    assert!(text.contains("searched kinds:"));
    let bad_args = mcp_handle(
        &state,
        &json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": {"name": "references", "arguments": {"symbol": "  "}}}),
    )
    .unwrap();
    assert_eq!(bad_args["result"]["isError"], true);
    // unknown method -> -32601
    let nope = mcp_handle(
        &state,
        &json!({"jsonrpc": "2.0", "id": 5, "method": "prompts/list"}),
    )
    .unwrap();
    assert_eq!(nope["error"]["code"], -32601);
}

// verify all tools dispatch as expected
#[test]
fn every_advertised_tool_dispatches() {
    let registry = mcp_tools(&RwLock::new(fixture()));
    let tools = registry["tools"].as_array().unwrap();
    assert!(!tools.is_empty(), "the registry advertises no tools");

    for t in tools {
        let name = t["name"].as_str().unwrap();
        let schema = &t["inputSchema"];

        let mut args = json!({});
        let obj = args.as_object_mut().unwrap();
        for req in schema["required"].as_array().unwrap() {
            let key = req.as_str().unwrap();
            let placeholder = match schema["properties"][key]["type"].as_str() {
                Some("integer") => json!(1),
                Some("boolean") => json!(false),
                _ => json!("charge"), // a name the fixture actually has
            };
            obj.insert(key.to_string(), placeholder);
        }

        let state = RwLock::new(fixture());
        let reply = mcp_handle(
            &state,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": name, "arguments": args}}),
        )
        .unwrap_or_else(|| panic!("{name}: a tools/call with an id must be answered"));

        assert!(
            reply.get("error").is_none(),
            "{name} is advertised by tools/list but does not dispatch: {}",
            reply["error"]
        );

        assert!(
            reply["result"]["content"][0]["text"].is_string(),
            "{name}: dispatched without content: {reply}"
        );
    }
}

#[test]
fn mcp_resources_roundtrip() {
    let state = RwLock::new(fixture());
    let list = mcp_resources_list(&state);
    let uris: Vec<&str> = list["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"ccc://index"));
    assert!(uris.iter().any(|u| u.ends_with("lib-money.rs.md")));
    let read =
        mcp_resources_read(&state, &json!({"uri": "ccc://entry/lib-money.rs.md"})).unwrap();
    assert!(read["contents"][0]["text"].as_str().unwrap().contains("charge"));
    assert!(mcp_resources_read(&state, &json!({"uri": "ccc://entry/ghost.md"})).is_err());
}

#[test]
fn http_routing_shapes() {
    let state = RwLock::new(fixture());
    let r = route(&state, "GET", "/find?q=charge", b"");
    assert_eq!(r.status, 200);
    assert_eq!(json_of(&r)["count"], 1);
    assert_eq!(route(&state, "GET", "/find", b"").status, 400);
    // absent symbol: 200 with zero hits, not 404 - the map has an answer
    let ghost = route(&state, "GET", "/references?symbol=ghost", b"");
    assert_eq!(ghost.status, 200);
    assert_eq!(json_of(&ghost)["counts"]["references"], 0);
    // a malformed request is still a 400
    assert_eq!(route(&state, "GET", "/references?symbol=", b"").status, 400);
    assert_eq!(route(&state, "GET", "/nope", b"").status, 404);
    assert_eq!(route(&state, "GET", "/mcp", b"").status, 405);
    // MCP notification over HTTP -> 202
    let n = route(
        &state,
        "POST",
        "/mcp",
        br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    assert_eq!(n.status, 202);
    assert!(matches!(n.body, ReplyBody::Empty));
    // URL-encoded queryy decodes
    let enc = route(&state, "GET", "/file?path=lib%2Fmoney.rs", b"");
    assert_eq!(enc.status, 200);
    // CORS preflight
    let pre = route(&state, "OPTIONS", "/fragment/find", b"");
    assert_eq!(pre.status, 204);
}

// The page goes with --no-html; the data behind it always answers.
#[test]
fn the_visualiser_page_goes_with_the_html_ui_and_its_data_does_not() {
    let state = RwLock::new(fixture());
    state.write().unwrap().html = false;
    assert_eq!(route(&state, "GET", "/vis", b"").status, 404);
    let data = route(&state, "GET", "/vis.json", b"");
    assert_eq!(data.status, 200);
    assert_eq!(json_of(&data)["schema"], ccc_vis::vis::SCHEMA);
    assert!(json_of(&data)["components"].as_array().unwrap().iter().any(|c| c["id"] == "lib/money.rs"));

    state.write().unwrap().html = true;
    let page = route(&state, "GET", "/vis", b"");
    assert_eq!(page.status, 200);
    let html = html_of(&page);
    assert!(html.contains("ccc vis") && html.contains("layoutFlow"), "the page and its script are inlined");
    assert!(!html.contains("/*__CCC_VIS_JS__*/"), "every placeholder is filled");

    let code = route(&state, "GET", "/vis/code?file=lib%2Fmoney.rs", b"");
    assert_eq!(code.status, 200);
    assert_eq!(json_of(&code)["file"], "lib/money.rs");
    assert_eq!(route(&state, "GET", "/vis/code", b"").status, 400);
    assert_eq!(route(&state, "GET", "/vis/code?file=ghost.rs", b"").status, 404);
    assert_eq!(route(&state, "GET", "/vis/flow?file=lib%2Fmoney.rs", b"").status, 400);
    assert_eq!(route(&state, "GET", "/vis/flow?file=lib%2Fmoney.rs&line=9999", b"").status, 404);
}

// a page could aim `search` at an intranet and read the answer, and the
// transcripts hold every prompt - both are an agent's alone
#[test]
fn search_and_violations_refuse_a_browser_page() {
    let state = RwLock::new(fixture());
    for (name, args) in [("search", json!({"url": "https://example.com/"})), ("violations", json!({}))] {
        let out = mcp_tool_call(&state, &json!({"name": name, "arguments": args}), true).unwrap();
        assert_eq!(out["isError"], true, "{name}");
        assert!(out["content"][0]["text"].as_str().unwrap().contains("browser page"), "{name}");
    }
    // an agent asking for plain http is refused before anything is fetched
    let out = mcp_tool_call(&state, &json!({"name": "search", "arguments": {"url": "http://example.com/"}}), false).unwrap();
    assert!(out["content"][0]["text"].as_str().unwrap().contains(ccc_agents::search::REFUSED));
}

// without the agents plugin its tools are not listed, and a call to one says how to add it
#[test]
fn the_agents_tools_need_the_agents_plugin() {
    let mut map = fixture();
    map.ext = Arc::new(ccc_plugin::Hosted::held_only(json!({})));
    let state = RwLock::new(map);
    let listed: Vec<String> = mcp_tools(&state)["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for name in AGENTS_TOOLS {
        assert!(!listed.iter().any(|n| n == name), "{name} is listed without the agents plugin");
        let out = mcp_tool_call(&state, &json!({"name": name, "arguments": {}}), false).unwrap();
        assert_eq!(out["isError"], true, "{name}");
        assert!(out["content"][0]["text"].as_str().unwrap().contains("ccc add agents"), "{name}: {out}");
    }
}

// Without the edit plugin no edit tool is listed, a lookup ends without a handle, a call to one
// says how to add it, and the instructions let the agent write with its own tools.
#[test]
fn the_edit_tools_need_the_edit_plugin() {
    let mut map = fixture();
    map.ext = Arc::new(ccc_plugin::Hosted::held_only(json!({})));
    let state = RwLock::new(map);
    let listed: Vec<String> = mcp_tools(&state)["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(!listed.iter().any(|n| n.starts_with("edit_")), "{listed:?}");
    let out = mcp_tool_call(&state, &json!({"name": "find", "arguments": {"query": "charge"}}), false).unwrap();
    let text = out["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("lib/money.rs") && !text.contains("handle:"), "{text}");
    let out = mcp_tool_call(&state, &json!({"name": "edit_text", "arguments": {"path": "lib/money.rs", "new": "", "intent": "x"}}), false).unwrap();
    assert_eq!(out["isError"], true);
    assert!(out["content"][0]["text"].as_str().unwrap().contains("ccc add edit"), "{out}");

    let text = mcp_initialize(&state, &json!({}))["instructions"].as_str().unwrap().to_string();
    assert!(!text.contains("ccc is the only writer") && text.contains("`ccc add edit`"), "{text}");
    assert!(!text.contains("`edit_text`") && !text.contains("`search`"), "{text}");
    for (i, section) in ["SEARCHING", "EDITING", "TOOLS"].iter().enumerate() {
        assert!(text.contains(&format!("{}. {section}", i + 1)), "sections are numbered as given: {text}");
    }
}

// The visualiser and replays are plugins too: without them each page under /vis says which
// to add, and the edit tools write all the same, with no timeline to tell.
#[test]
fn the_visualiser_and_replays_need_their_plugins() {
    let (dir, state) = scratch("no-vis", &[("src/pay.rs", "pub fn charge(n: i32) -> i32 {\n    n\n}\n")]);
    {
        let h = ccc_plugin::Hosted::held_only(json!({ "root": dir.0 }));
        h.hold("edit", ccc_edit::extension::handler()).unwrap();
        state.write().unwrap().ext = Arc::new(h);
    }
    for (url, plugin) in [
        ("/vis", "vis"),
        ("/vis.json", "vis"),
        ("/vis/events?since=0", "vis"),
        ("/vis/replays", "replay"),
        ("/vis/voice", "replay"),
        ("/vis/events?replay=main", "replay"),
        ("/vis/event?replay=main&seq=1", "replay"),
    ] {
        let r = route(&state, "GET", url, b"");
        assert_eq!(r.status, 404, "{url}");
        let err = json_of(&r)["error"].as_str().unwrap_or_default();
        assert!(err.contains(&format!("`ccc add {plugin}`")), "{url}: {err}");
    }
    let (err, out) = tool(&state, "references", json!({"symbol": "charge"}));
    assert!(!err, "{out}");
    let (err, out) = tool(&state, "edit_text", json!({"path": "src/pay.rs", "old": "    n\n", "new": "    n + 1\n", "apply": true}));
    assert!(!err && out.contains("map rescanned"), "{out}");
    assert!(read(&dir, "src/pay.rs").contains("n + 1"));
}

#[test]
fn a_wildcard_bind_is_advertised_as_loopback() {
    let wild: std::net::SocketAddr = "0.0.0.0:6767".parse().unwrap();
    assert_eq!(browser_origin(&wild), "http://127.0.0.1:6767");
    let v6: std::net::SocketAddr = "[::]:80".parse().unwrap();
    assert_eq!(browser_origin(&v6), "http://127.0.0.1:80");
    let lan: std::net::SocketAddr = "192.168.1.9:6767".parse().unwrap();
    assert_eq!(browser_origin(&lan), "http://192.168.1.9:6767");
    let loop6: std::net::SocketAddr = "[::1]:6767".parse().unwrap();
    assert_eq!(browser_origin(&loop6), "http://[::1]:6767");
}

#[test]
fn html_fragments_for_htmx() {
    let state = RwLock::new(fixture());
    // hits are Tailwind-classed HTML with file:line locations
    let hit = route(&state, "GET", "/fragment/find?q=charge", b"");
    assert_eq!(hit.status, 200);
    let html = html_of(&hit);
    assert!(html.contains("lib/money.rs"));
    assert!(html.contains("match(es)"));
    // a miss is 200 with zero counts and its nearest-name hint inline, so
    // HTMX always swaps and the panel never dead-ends
    let miss = route(&state, "GET", "/fragment/references?symbol=ghost", b"");
    assert_eq!(miss.status, 200);
    assert!(html_of(&miss).contains("0 definition(s), 0 reference(s)"));
    // malformed input is still the inline error styling
    let bad_req = route(&state, "GET", "/fragment/references?symbol=", b"");
    assert_eq!(bad_req.status, 200);
    assert!(html_of(&bad_req).contains("empty symbol"));
    // dependencies: whole graph and per-file
    let graph = route(&state, "GET", "/fragment/dependencies", b"");
    assert!(html_of(&graph).contains("edge(s)"));
    let one = route(&state, "GET", "/fragment/dependencies?file=lib/money.rs", b"");
    assert!(html_of(&one).contains("depended on by"));
    // health chip
    let health = route(&state, "GET", "/fragment/health", b"");
    assert!(html_of(&health).contains("files"));
    // fragment content is escaped (searching for markup finds nothing raw)
    let esc_probe = route(&state, "GET", "/fragment/find?q=%3Cscript%3E", b"");
    assert!(!html_of(&esc_probe).contains("<script>"));
}

#[test]
fn origin_gate() {
    assert!(origin_ok(None));
    assert!(origin_ok(Some("http://localhost:3000")));
    assert!(origin_ok(Some("http://127.0.0.1")));
    // file:// pages (the generated changes HTML report) send Origin: null
    assert!(origin_ok(Some("null")));
    assert!(!origin_ok(Some("https://evil.example.com")));
    assert!(!origin_ok(Some("http://nullable.example.com")));
}
