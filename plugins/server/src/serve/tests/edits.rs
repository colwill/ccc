use super::*;

#[test]
fn a_find_handle_renames_the_definitions_and_follows_them_to_their_callers() {
    let (dir, state) = scratch(
        "rename",
        &[
            (
                "src/greet.rs",
                "pub fn hello_all() -> Result<(), String> { Ok(()) }\npub fn hello_world() -> Result<(), String> {\n    Ok(())\n}\n",
            ),
            (
                "src/main.rs",
                "mod greet;\nfn main() {\n    greet::hello_all().unwrap();\n    // hello_world is the second greeting\n    greet::hello_world().unwrap();\n    let _s = \"hello_world\";\n}\n",
            ),
        ],
    );
    let (err, found) = tool(&state, "find", json!({"query": "hello"}));
    assert!(!err, "{found}");
    let handle = id_after(&found, "handle: `");

    let (err, staged) = tool(&state, "edit_rename", json!({"result": handle, "to": "hi"}));
    assert!(!err, "{staged}");
    assert!(staged.contains("`hello_all` -> `hi_all`") && staged.contains("`hello_world` -> `hi_world`"), "{staged}");
    assert!(staged.contains("+pub fn hi_all()"), "the diff is shown before anything is written: {staged}");
    // the comment and the string spell a name and are listed, not changed
    assert!(staged.contains("comments and strings that spell an old name"), "{staged}");
    assert!(read(&dir, "src/greet.rs").contains("hello_all"), "staging writes nothing");

    let cs = id_after(&staged, "changeset `");
    let (err, applied) = tool(&state, "edit_apply", json!({"changeset": cs}));
    assert!(!err, "{applied}");
    assert!(applied.contains(&format!("applied changeset `{cs}`")), "{applied}");
    assert_eq!(
        read(&dir, "src/greet.rs"),
        "pub fn hi_all() -> Result<(), String> { Ok(()) }\npub fn hi_world() -> Result<(), String> {\n    Ok(())\n}\n"
    );
    let main = read(&dir, "src/main.rs");
    assert!(main.contains("greet::hi_all().unwrap();") && main.contains("greet::hi_world().unwrap();"), "{main}");
    assert!(main.contains("// hello_world is the second greeting") && main.contains("\"hello_world\""), "{main}");
    // the map already sees the change - no `refresh` needed
    let (_, after) = tool(&state, "find", json!({"query": "hi_all"}));
    assert!(after.contains("src/greet.rs"), "{after}");

    // and it can be taken back
    let (err, reverted) = tool(&state, "edit_revert", json!({"changeset": cs}));
    assert!(!err, "{reverted}");
    assert!(read(&dir, "src/greet.rs").contains("pub fn hello_all()"));
    assert!(read(&dir, "src/main.rs").contains("greet::hello_all()"));
}

#[test]
fn a_rename_reaches_code_the_map_skips() {
    let (dir, state) = scratch(
        "skip",
        &[(
            "src/lib.rs",
            "fn condense(t: &str) -> String { t.to_string() }\n\n// ccc:skip\nfn hidden(t: &str) -> String {\n    condense(t)\n}\n\npub fn shown(t: &str) -> String { condense(t) }\n",
        )],
    );
    let (_, refs) = tool(&state, "references", json!({"symbol": "condense"}));
    // the skipped body is no indexed site - it shows only as withdrawn text
    let indexed = refs.split("## in code `ccc:skip` withdrew").next().unwrap_or_default();
    assert!(!indexed.contains(":5 "), "the skipped body is not in the map: {refs}");
    assert!(refs.contains("src/lib.rs:5 `condense(t)`"), "{refs}");
    let handle = id_after(&refs, "handle: `");
    let (err, out) = tool(&state, "edit_rename", json!({"result": handle, "to": "summarise", "apply": true}));
    assert!(!err, "{out}");
    assert!(out.contains("1 followed"), "{out}");
    let lib = read(&dir, "src/lib.rs");
    assert!(!lib.contains("condense"), "{lib}");
    assert!(lib.contains("    summarise(t)\n"), "{lib}");
}

#[test]
fn a_shared_name_is_not_followed_but_handed_back() {
    let (dir, state) = scratch(
        "shared",
        &[
            ("a.rs", "pub fn helper() -> u32 { 1 }\npub fn use_a() -> u32 { helper() }\n"),
            ("b.rs", "pub fn helper() -> u32 { 2 }\npub fn use_b() -> u32 { helper() }\n"),
        ],
    );
    let (_, found) = tool(&state, "find", json!({"query": "helper", "kind": "func"}));
    let (err, staged) = tool(&state, "edit_rename", json!({"result": id_after(&found, "handle: `"), "to": "aid"}));
    assert!(!err, "{staged}");
    assert!(staged.contains("2 definitions share the name"), "{staged}");
    let cs = id_after(&staged, "changeset `");
    // the follow-up handle pulls the callers into the same changeset
    let rest = id_after(&staged, "handle `");
    let (err, more) = tool(&state, "edit_rename", json!({"result": rest, "to": "aid", "changeset": cs}));
    assert!(!err, "{more}");
    let (err, applied) = tool(&state, "edit_apply", json!({"changeset": cs}));
    assert!(!err, "{applied}");
    assert!(applied.contains("verified: no identifier in the project is still named `helper`"), "{applied}");
    assert_eq!(read(&dir, "a.rs"), "pub fn aid() -> u32 { 1 }\npub fn use_a() -> u32 { aid() }\n");
}

#[test]
fn a_delete_refuses_while_callers_remain_and_takes_them_when_handed_back() {
    let (dir, state) = scratch(
        "delete",
        &[(
            "src/lib.rs",
            "/// tidy the input\n#[inline]\nfn tidy(x: u32) -> u32 { x }\n\nfn keep() -> u32 {\n    tidy(1);\n    2\n}\n",
        )],
    );
    let (_, found) = tool(&state, "find", json!({"query": "tidy", "kind": "func"}));
    let (err, refused) = tool(&state, "edit_delete", json!({"result": id_after(&found, "handle: `")}));
    assert!(err, "a definition with a live caller is not deleted: {refused}");
    assert!(refused.contains("src/lib.rs:6"), "{refused}");

    let (_, refs) = tool(&state, "references", json!({"symbol": "tidy"}));
    let (err, out) = tool(&state, "edit_delete", json!({"result": id_after(&refs, "handle: `"), "apply": true}));
    assert!(!err, "{out}");
    assert_eq!(read(&dir, "src/lib.rs"), "fn keep() -> u32 {\n    2\n}\n");
}

#[test]
fn an_insert_lands_beside_a_definition_at_its_indentation() {
    let (dir, state) = scratch("insert", &[("src/lib.rs", "fn keep() -> u32 {\n    2\n}\n")]);
    let (_, found) = tool(&state, "find", json!({"query": "keep", "kind": "func"}));
    let (err, out) = tool(
        &state,
        "edit_insert",
        json!({"result": id_after(&found, "handle: `"), "text": "fn added() -> u32 {\n    3\n}", "apply": true}),
    );
    assert!(!err, "{out}");
    assert_eq!(read(&dir, "src/lib.rs"), "fn keep() -> u32 {\n    2\n}\n\nfn added() -> u32 {\n    3\n}\n");
}

#[test]
fn a_staged_write_is_refused_once_the_file_moves_under_it() {
    let (dir, state) = scratch("stale", &[("notes.md", "one\ntwo\n")]);
    let (err, staged) = tool(&state, "edit_text", json!({"path": "notes.md", "old": "two", "new": "2"}));
    assert!(!err, "{staged}");
    fs::write(dir.0.join("notes.md"), "one\ntwo\nthree\n").unwrap();
    let cs = id_after(&staged, "changeset `");
    let (err, out) = tool(&state, "edit_apply", json!({"changeset": cs}));
    assert!(err && out.contains("changed on disk since it was staged"), "{out}");
    assert_eq!(read(&dir, "notes.md"), "one\ntwo\nthree\n", "nothing was written");
    let (err, out) = tool(&state, "edit_discard", json!({"changeset": cs}));
    assert!(!err, "the refused changeset is still pending: {out}");
}

#[test]
fn edit_text_creates_rewrites_removes_and_stays_in_the_root() {
    let (dir, state) = scratch("text", &[("a.txt", "x x\n")]);
    let (err, out) = tool(&state, "edit_text", json!({"path": "a.txt", "old": "x", "new": "y"}));
    assert!(err && out.contains("2 times"), "an ambiguous `old` is refused: {out}");
    let (err, out) = tool(&state, "edit_text", json!({"path": "docs/new.md", "new": "# new\n", "apply": true}));
    assert!(!err, "{out}");
    assert_eq!(read(&dir, "docs/new.md"), "# new\n");
    let (err, out) = tool(&state, "edit_text", json!({"path": "docs/new.md", "delete": true, "apply": true}));
    assert!(!err, "{out}");
    assert!(!dir.0.join("docs/new.md").exists());
    for bad in ["../escape.txt", ".git/config", ".ccc/edits.jsonl"] {
        let (err, out) = tool(&state, "edit_text", json!({"path": bad, "new": "x", "apply": true}));
        assert!(err, "{bad} was written: {out}");
    }
    // the ledger `prompts` reads back holds what was applied, and stays out of git
    let ledger = ccc_prompts::ledger::LEDGER_NAME;
    assert!(fs::read_to_string(dir.0.join(".ccc").join(ledger)).unwrap().contains("docs/new.md"));
    assert!(read(&dir, ".gitignore").contains(&format!("/.ccc/{ledger}")));
}

#[test]
fn edit_move_carries_a_directory_and_the_map_follows() {
    let (dir, state) = scratch("move", &[("src/lib.rs", "pub fn a() {}\n"), ("src/util/b.rs", "pub fn helper() {}\n")]);
    let (err, staged) = tool(&state, "edit_move", json!({"from": "src/util", "to": "src/helpers"}));
    assert!(!err && staged.contains("rename src/util/b.rs -> src/helpers/b.rs"), "{staged}");
    let (err, out) = tool(&state, "edit_apply", json!({"changeset": id_after(&staged, "changeset `")}));
    assert!(!err && out.contains("src/helpers/b.rs (moved from src/util/b.rs)"), "{out}");
    assert_eq!(read(&dir, "src/helpers/b.rs"), "pub fn helper() {}\n");
    assert!(!dir.0.join("src/util").exists(), "the emptied directory is gone");
    // the rescanned map finds the function at its new path
    let (_, found) = tool(&state, "find", json!({"query": "helper"}));
    assert!(found.contains("src/helpers/b.rs"), "{found}");
    let (err, out) = tool(&state, "edit_move", json!({"from": "src/lib.rs"}));
    assert!(err && out.contains("missing `to`"), "{out}");
}

#[test]
fn the_edit_tools_refuse_a_browser_page() {
    let (dir, state) = scratch("origin", &[("a.txt", "x\n")]);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "edit_text", "arguments": {"path": "a.txt", "new": "pwned", "apply": true}}});
    let bytes = serde_json::to_vec(&body).unwrap();
    // `null` is what a file:// page or a sandboxed frame sends - fine for reading, never for writing
    let r = route_from(&state, "POST", "/mcp", &bytes, Some("null"));
    let v = json_of(&r);
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert_eq!(read(&dir, "a.txt"), "x\n");
    // the read tools still answer the same page
    let find = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                      "params": {"name": "index", "arguments": {}}});
    let r = route_from(&state, "POST", "/mcp", &serde_json::to_vec(&find).unwrap(), Some("null"));
    assert_eq!(json_of(&r)["result"]["isError"], false);
}
