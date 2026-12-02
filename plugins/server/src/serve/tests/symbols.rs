use super::*;

// The schema lives in a sibling protos checkout, named by `contracts`; the
// lookup is spelled the way the rust caller spells it.
#[test]
fn references_to_an_rpc_list_its_handlers_and_callers_in_every_language() {
    let base = std::env::temp_dir().join(format!("ccc-serve-rpc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (app, protos) = (base.join("app"), base.join("protos/acme/billing/v1"));
    fs::create_dir_all(app.join(".ccc")).unwrap();
    fs::create_dir_all(app.join("svc")).unwrap();
    fs::create_dir_all(app.join("client/src")).unwrap();
    fs::create_dir_all(&protos).unwrap();
    fs::write(
        protos.join("billing.proto"),
        "syntax = \"proto3\";\npackage acme.billing.v1;\n\
         message CreateInvoiceRequest { string customer = 1; }\n\
         message Invoice { string id = 1; }\n\
         service Billing { rpc CreateInvoice(CreateInvoiceRequest) returns (Invoice); }\n",
    )
    .unwrap();
    fs::write(
        app.join(".ccc/map.json"),
        "{\"contracts\": [\"../protos/**/*.proto\"]}\n",
    )
    .unwrap();
    fs::write(
        app.join("svc/server.go"),
        "package svc\nimport billingv1 \"github.com/acme/gen/acme/billing/v1\"\n\
         type server struct{}\n\
         func (s *server) CreateInvoice(ctx context.Context, req *billingv1.CreateInvoiceRequest) (*billingv1.Invoice, error) {\n\
         \treturn nil, nil\n}\n",
    )
    .unwrap();
    fs::write(
        app.join("client/src/lib.rs"),
        "use billing::v1::billing_client::BillingClient;\n\
         pub async fn charge() {\n\
         \x20   let mut client = BillingClient::connect(\"http://x\").await.unwrap();\n\
         \x20   client.create_invoice(req).await;\n\
         }\n",
    )
    .unwrap();
    let map = MapState::build(&app).unwrap();
    let _ = fs::remove_dir_all(&base);

    for symbol in ["create_invoice", "Billing.CreateInvoice", "acme.billing.v1.Billing/CreateInvoice"] {
        let v = q_references(&map, symbol).unwrap();
        let rpcs = v["rpcs"].as_array().unwrap_or_else(|| panic!("{symbol}: {v}"));
        assert_eq!(rpcs.len(), 1, "{symbol}");
        let rpc = &rpcs[0];
        assert_eq!(rpc["key"], "acme.billing.v1.Billing/CreateInvoice");
        assert_eq!(rpc["schema"]["in_project"], false);
        assert_eq!(rpc["handlers"][0]["file"], "svc/server.go");
        assert_eq!(rpc["handlers"][0]["evidence"], "request-type");
        assert_eq!(rpc["callers"][0]["file"], "client/src/lib.rs");
        assert_eq!(rpc["callers"][0]["caller"], "charge");
        assert_eq!(rpc["callers"][0]["language"], "rust");
        assert!(v.get("miss").is_none(), "{symbol}: an rpc hit is not a miss");
    }
    let md = md_references(&q_references(&map, "create_invoice").unwrap());
    assert!(md.contains("## rpc acme.billing.v1.Billing/CreateInvoice"), "{md}");
    assert!(md.contains("client/src/lib.rs:4 charge [rust, stub-type]"), "{md}");
    assert!(q_references(&map, "Ledger.CreateInvoice").unwrap().get("rpcs").is_none());
}

#[test]
fn a_facade_qualifier_resolves_through_the_re_export() {
    let map = fixture_crate();
    // `shop::checkout` is a real path to src/store.rs, but `shop` names
    // neither that file nor an owning type - without following the re-export
    // the definition is withheld as a name-only collision
    let via_crate = q_references(&map, "shop::checkout").unwrap();
    assert_eq!(via_crate["counts"]["definitions"], 1, "{via_crate:#}");
    assert_eq!(via_crate["definitions"][0]["file"], "src/store.rs");
    assert!(via_crate.get("name_only_matches").is_none());

    // the fuller path a caller may equally write
    let via_module = q_references(&map, "shop::store::checkout").unwrap();
    assert_eq!(via_module["counts"]["definitions"], 1);
    assert_eq!(via_module["definitions"][0]["file"], "src/store.rs");

    // the module's own path still resolves, as it always did
    assert_eq!(
        q_references(&map, "store::checkout").unwrap()["counts"]["definitions"],
        1
    );

    // a type published the same way
    let basket = q_references(&map, "shop::Basket").unwrap();
    assert_eq!(basket["counts"]["definitions"], 1);
    assert_eq!(basket["definitions"][0]["kind"], "type");

    // and a glob re-export carries the whole module with it
    let globbed = q_references(&map, "shop::open").unwrap();
    assert_eq!(globbed["counts"]["definitions"], 1, "{globbed:#}");
    assert_eq!(globbed["definitions"][0]["file"], "src/api.rs");
}

#[test]
fn a_published_symbol_says_so_however_the_lookup_was_spelled() {
    let map = fixture_crate();
    let v = q_references(&map, "checkout").unwrap();
    let exported = v["exported_as"].as_array().expect("published");
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0]["path"], "shop::checkout");
    assert_eq!(exported[0]["from"], "store");
    assert_eq!(exported[0]["at"], "src/lib.rs:4");
    assert!(
        md_references(&v).contains("shop::checkout (from store, at src/lib.rs:4)"),
        "{}",
        md_references(&v)
    );

    // the re-export is a route to the symbol, not a use of it
    let kinds: Vec<&str> = v["references"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"reexport"), "{kinds:?}");

    // `tally` lives in the same re-exported module but is not named by the
    // re-export, so it is not published and must not claim to be
    let private = q_references(&map, "tally").unwrap();
    assert_eq!(private["counts"]["definitions"], 1);
    assert!(private.get("exported_as").is_none(), "{private:#}");
    // and a facade path that was never published does not resolve
    let bogus = q_references(&map, "shop::tally").unwrap();
    assert_eq!(bogus["counts"]["definitions"], 0);
    assert!(bogus["name_only_matches"].as_array().is_some(), "{bogus:#}");
}

#[test]
fn type_definitions_are_findable() {
    let map = fixture_imports();
    // a struct used only through its type used to be invisible: extracted
    // into FileCache::types, never searched
    let found = q_find(&map, "Basket", "type").unwrap();
    assert_eq!(found["count"], 1);
    assert_eq!(found["results"][0]["kind"], "type");
    assert_eq!(found["results"][0]["file"], "src/store.rs");
    assert_eq!(found["results"][0]["type"], "struct");
    // and it resolves as a definition, with its import as a reference
    let refs = q_references(&map, "Basket").unwrap();
    assert_eq!(refs["counts"]["definitions"], 1);
    assert_eq!(refs["definitions"][0]["kind"], "type");
    let import_refs: Vec<_> = refs["references"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "import")
        .collect();
    assert_eq!(import_refs.len(), 1);
    assert_eq!(import_refs[0]["file"], "src/api.rs");
    // enums count too, from the other fixture
    let modes = q_find(&fixture(), "Mode", "type").unwrap();
    assert_eq!(modes["count"], 1);
    assert_eq!(modes["results"][0]["type"], "enum");
}

#[test]
fn imports_are_the_only_trace_a_derive_leaves() {
    let map = fixture_imports();
    // `use serde::Serialize` never calls anything - the import is the only
    // evidence, and without it a miss could not be told from a coverage gap
    let refs = q_references(&map, "serde::Serialize").unwrap();
    assert_eq!(refs["counts"]["references"], 1);
    assert_eq!(refs["references"][0]["kind"], "import");
    assert_eq!(refs["references"][0]["file"], "src/store.rs");
    assert_eq!(refs["references"][0]["module"], "serde");
    // a braced import binds each name separately
    assert_eq!(
        q_references(&map, "globset::GlobSet").unwrap()["counts"]["references"],
        1
    );
    // and the bare name finds it without the qualifier
    let bare = q_find(&map, "GlobSet", "any").unwrap();
    assert!(bare["count"].as_u64().unwrap() >= 1);
    assert!(bare["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["kind"] == "import"));
    // a wrong qualifier still answers zero rather than erroring
    let wrong = q_references(&map, "notacrate::Serialize").unwrap();
    assert_eq!(wrong["counts"]["references"], 0);
    assert_eq!(wrong["miss"], true);
}

#[test]
fn a_qualifier_narrows_definitions_by_owning_type() {
    let map = fixture_imports();
    // two `new`s, one per struct: the qualifier picks the right one
    for (symbol, file) in [("Basket::new", "src/store.rs"), ("Cart::new", "src/api.rs")] {
        let refs = q_references(&map, symbol).unwrap();
        assert_eq!(refs["counts"]["definitions"], 1, "{symbol}");
        assert_eq!(refs["definitions"][0]["file"], file, "{symbol}");
        assert!(refs["name_only_matches"].is_null(), "{symbol}");
    }
    // an unrelated qualifier resolves to neither. This is the `Regex::new`
    // case: it used to report whichever project `new` came first.
    let outside = q_references(&map, "Regex::new").unwrap();
    assert_eq!(outside["counts"]["definitions"], 0);
    assert_eq!(outside["name_only_matches"].as_array().unwrap().len(), 2);
    let md = md_references(&outside);
    assert!(md.contains("sharing the name only"));
    assert!(md.contains("owner=Basket"));
    // an unqualified lookup is unchanged: every same-named definition
    let bare = q_references(&map, "new").unwrap();
    assert_eq!(bare["counts"]["definitions"], 2);
}

#[test]
fn a_trailing_separator_lists_a_whole_qualifier() {
    let map = fixture_imports();
    // `serde::` names a qualifier with no symbol after it
    let all = q_find(&map, "serde::", "any").unwrap();
    assert_eq!(all["count"], 1);
    assert_eq!(all["results"][0]["kind"], "import");
    assert_eq!(all["results"][0]["module"], "serde");
    // the dot form behaves the same, and a qualifier-only query matches by
    // prefix: `money::Mode::Fast` is under `money`, though `money` is not
    // the tail of its qualifier and a named lookup would not match it
    assert_eq!(q_find(&fixture(), "money.", "any").unwrap()["count"], 3);
    assert_eq!(q_find(&fixture(), "money::MAX", "any").unwrap()["count"], 1);
    // a separator with nothing in front names nothing
    assert!(q_find(&map, "::", "any").is_err());
}

#[test]
fn a_miss_reports_its_coverage_and_the_nearest_names() {
    let map = fixture_imports();
    let miss = q_references(&map, "Baskett").unwrap();
    assert_eq!(miss["miss"], true);
    // the kinds it covered, so zero cannot be misread as "not indexed"
    let searched: Vec<&str> = miss["searched"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    assert!(searched.contains(&"type") && searched.contains(&"import"));
    // one typo away from a real name, and the type definition is among the
    // suggestions rather than only the import that binds it
    assert_eq!(miss["suggestions"][0]["name"], "Basket");
    assert!(miss["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "Basket" && s["kind"] == "type"));
    let md = md_references(&miss);
    assert!(md.contains("searched kinds:"));
    assert!(md.contains("nearest indexed names: Basket"));
    // nothing remotely close: still an answer, just without guesses
    let far = q_references(&map, "zzzzzzzzzz").unwrap();
    assert!(far["suggestions"].as_array().unwrap().is_empty());
    assert!(md_references(&far).contains("searched kinds:"));
}

#[test]
fn a_miss_says_whether_the_qualifier_itself_is_used() {
    let map = fixture_imports();
    // covers case where `serde::Deserializer` absent, but `serde`
    // is imported two lines away
    let wrong_symbol = q_references(&map, "serde::Deserializer").unwrap();
    assert_eq!(wrong_symbol["miss"], true);
    assert_eq!(wrong_symbol["qualifier_sites"], 1);
    assert_eq!(wrong_symbol["declared"], true);
    assert_eq!(wrong_symbol["external_dependency"]["name"], "serde");
    let md = md_references(&wrong_symbol);
    assert!(md.contains("`serde` itself IS used"));
    assert!(md.contains("src/store.rs:1"));
    assert!(md.contains("do not read this miss as the module being unused"));

    // nothing names it and no manifest declares it: the negative is now
    // safe to act on, and says so.
    let truly_absent = q_references(&map, "tokio::spawn").unwrap();
    assert_eq!(truly_absent["qualifier_sites"], 0);
    assert_eq!(truly_absent["declared"], false);
    assert!(truly_absent["external_dependency"].is_null());
    assert!(md_references(&truly_absent).contains("evidence of absence"));

    // declared but never referenced anywhere - worth a human look.
    let unused = q_references(&map, "tempfile::TempDir").unwrap();
    assert_eq!(unused["qualifier_sites"], 0);
    assert_eq!(unused["declared"], true);
    assert!(md_references(&unused).contains("declared and never referenced"));

    // `find` carries the same verdict
    let found = q_find(&map, "serde::Deserializer", "any").unwrap();
    assert_eq!(found["count"], 0);
    assert_eq!(found["qualifier_sites"], 1);
    assert!(md_find(&found).contains("`serde` itself IS used"));
}

#[test]
fn suggestions_never_guess_wildly() {
    assert_eq!(name_distance("charge", "charge"), Some(0));
    assert!(name_distance("charge", "recharge") < name_distance("charge", "charhe"));
    assert!(name_distance("charge", "charge_all") < name_distance("charge", "charge_all_now"));
    // far enough apart is no suggestion at all, not a bad one
    assert_eq!(name_distance("charge", "zzzzzz"), None);
    assert_eq!(edit_distance("abc", "abcdefgh", 2), None);
    assert_eq!(edit_distance("kitten", "sitting", 3), Some(3));
}

#[test]
fn find_kinds_are_validated_and_reported() {
    let map = fixture_imports();
    assert!(q_find(&map, "Basket", "bogus").is_err());
    // every answer says what it looked at
    let f = q_find(&map, "Basket", "any").unwrap();
    let searched: Vec<&str> = f["searched"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    assert!(searched.contains(&"type") && searched.contains(&"import"));
    // a miss carries suggestions and the coverage "note" into the markdown
    let miss = q_find(&map, "Baskett", "any").unwrap();
    assert_eq!(miss["count"], 0);
    assert!(md_find(&miss).contains("nearest indexed names: Basket"));
}

#[test]
fn find_qualified_queries_match_call_sites() {
    let map = fixture();
    // qualified query resolves against call sites, dot or colons
    for query in ["money::charge", "money.charge"] {
        let found = q_find(&map, query, "any").unwrap();
        assert_eq!(found["count"], 1, "query {query}");
        assert_eq!(found["results"][0]["kind"], "call");
        assert_eq!(found["results"][0]["file"], "api/main.rs");
        assert_eq!(found["results"][0]["qualifier"], "money");
    }
    // wrong qualifier matches nothing
    assert_eq!(q_find(&map, "bogus::charge", "any").unwrap()["count"], 0);
    // kind=call searches call sites without a qualifier
    let calls = q_find(&map, "charge", "call").unwrap();
    assert_eq!(calls["count"], 1);
    assert_eq!(calls["results"][0]["caller"], "handle");
    // unqualified `any` still returns only the definition, not the call
    assert_eq!(q_find(&map, "charge", "any").unwrap()["count"], 1);
}

#[test]
fn references_finds_defs_and_calls() {
    let map = fixture();
    let refs = q_references(&map, "charge").unwrap();
    assert_eq!(refs["counts"]["definitions"], 1);
    assert_eq!(refs["counts"]["references"], 1);
    assert_eq!(refs["references"][0]["file"], "api/main.rs");
    assert_eq!(refs["references"][0]["qualifier"], "money");
    // a genuine absence is an answer: zero hits, the kinds covered, and the
    // nearest names - not an error that reads as "stop looking"
    let miss = q_references(&map, "nowhere").unwrap();
    assert_eq!(miss["counts"]["definitions"], 0);
    assert_eq!(miss["counts"]["references"], 0);
    assert!(miss["searched"].as_array().unwrap().contains(&json!("import")));
    assert!(miss["suggestions"].as_array().is_some());
    // only a malformed request is still an error
    assert!(q_references(&map, "  ").is_err());
}

#[test]
fn references_accepts_qualified_names() {
    let map = fixture();
    let refs = q_references(&map, "money::charge").unwrap();
    assert_eq!(refs["name"], "charge");
    assert_eq!(refs["qualifier"], "money");
    assert_eq!(refs["counts"]["definitions"], 1);
    assert_eq!(refs["counts"]["references"], 1);
    assert_eq!(refs["definitions"][0]["file"], "lib/money.rs");
    // A qualifier that names neither a file nor an owning type does not
    // resolve to the bare-name definition: `bogus::charge` is not this
    // `charge`. It is reported apart, as the name collision it is.
    let miss = q_references(&map, "bogus::charge").unwrap();
    assert_eq!(miss["counts"]["references"], 0);
    assert_eq!(miss["counts"]["definitions"], 0);
    assert_eq!(miss["name_only_matches"].as_array().unwrap().len(), 1);
    assert_eq!(miss["name_only_matches"][0]["file"], "lib/money.rs");
    assert!(md_references(&miss).contains("sharing the name only"));
    // dot-form qualifier works the same as colons
    assert_eq!(
        q_references(&map, "money.charge").unwrap()["counts"]["references"],
        1
    );
}

#[test]
fn references_and_find_cover_qualified_usages() {
    let map = fixture();
    // `money::MAX` in api/main.rs is a usage, not a call
    let refs = q_references(&map, "money::MAX").unwrap();
    assert_eq!(refs["counts"]["references"], 1);
    assert_eq!(refs["references"][0]["kind"], "use");
    assert_eq!(refs["references"][0]["file"], "api/main.rs");
    assert_eq!(refs["references"][0]["caller"], "cap");
    // the const declaration is its definition, narrowed by the qualifier
    assert_eq!(refs["counts"]["definitions"], 1);
    assert_eq!(refs["definitions"][0]["kind"], "const");
    assert_eq!(refs["definitions"][0]["file"], "lib/money.rs");
    // unqualified `find` surfaces constant-like usages alongside the const
    let found = q_find(&map, "MAX", "any").unwrap();
    let kinds: Vec<_> = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(kinds.contains(&"const".to_string()));
    assert!(kinds.contains(&"use".to_string()));
}

#[test]
fn enum_variants_pair_declaration_with_usages() {
    let map = fixture();
    // `Mode::Fast`: declaration in lib/money.rs, usage in api/main.rs
    let refs = q_references(&map, "Mode::Fast").unwrap();
    assert_eq!(refs["counts"]["definitions"], 1);
    assert_eq!(refs["definitions"][0]["kind"], "const");
    assert_eq!(refs["definitions"][0]["file"], "lib/money.rs");
    assert_eq!(refs["definitions"][0]["type"], "Mode");
    assert_eq!(refs["counts"]["references"], 1);
    assert_eq!(refs["references"][0]["kind"], "use");
    assert_eq!(refs["references"][0]["file"], "api/main.rs");
    assert_eq!(refs["references"][0]["caller"], "pick");
    // the deep qualifier is preserved on the usage
    assert_eq!(refs["references"][0]["qualifier"], "money::Mode");
}

// Code `ccc:skip` withdrew is unindexed, not absent: a lookup that misses
// has to say where it could not look, and show what the text there holds.
#[test]
fn a_miss_searches_the_code_ccc_skip_withdrew() {
    let (_dir, state) = scratch(
        "withdrawn",
        &[
            // a blank line under the marker: the whole file goes
            (
                "src/hidden.rs",
                "//! generated\n// ccc:skip\n\npub fn detect_crossings() -> usize { 1 }\n",
            ),
            // directly above a definition: only that function goes
            (
                "src/main.rs",
                "use std::fmt;\n// ccc:skip\nfn shadow() { reach_out(); }\n\nfn main() { println!(\"hi\"); }\n",
            ),
        ],
    );
    let map = state.read().unwrap();
    assert_eq!(map.withdrawn, vec!["src/hidden.rs".to_string()]);

    let v = q_find(&map, "detect_crossings", "any").unwrap();
    assert_eq!(v["count"], 0);
    assert_eq!(v["withdrawn"]["match_count"], 1, "{v}");
    assert_eq!(v["withdrawn"]["matches"][0]["file"], "src/hidden.rs");
    assert_eq!(v["withdrawn"]["matches"][0]["line"], 4);
    let md = md_find(&v);
    assert!(md.contains("in code `ccc:skip` withdrew"), "{md}");
    assert!(md.contains("src/hidden.rs:4"), "{md}");

    // a function withdrawn from a mapped file is searched too - its span only
    let r = q_references(&map, "reach_out").unwrap();
    assert_eq!(r["withdrawn"]["match_count"], 1, "{r}");
    assert_eq!(r["withdrawn"]["matches"][0]["line"], 3);

    // nothing withdrawn names it either, and the answer says it looked
    let none = q_references(&map, "nowhere_at_all").unwrap();
    assert_eq!(none["withdrawn"]["match_count"], 0);
    assert!(md_references(&none).contains("not in code `ccc:skip` withdrew either"));

    // the index names the withdrawn file, and `file` explains a lookup of it
    assert!(idx_md(&q_index(&map, None)).contains("withdrawn by `ccc:skip`"));
    let err = q_file(&map, "src/hidden.rs").unwrap_err();
    assert!(err.contains("ccc:skip"), "{err}");
}

// A type only ever built - a struct literal, a `new` - is still found where it is constructed,
// and a rename that starts from `references` reaches those sites too.
#[test]
fn references_find_where_a_type_is_constructed() {
    let (dir, state) = scratch(
        "construct",
        &[
            ("src/model.rs", "pub struct Point { pub x: i32 }\n\npub fn origin() -> Point {\n    Point { x: 0 }\n}\n"),
            (
                "src/main.rs",
                "mod model;\nuse model::Point;\n\nfn main() {\n    let p = Point { x: 1 };\n    let _q = model::Point { x: p.x };\n}\n",
            ),
            ("web/app.js", "class Widget {}\nfunction make() { return new Widget(); }\n"),
        ],
    );
    {
        let map = state.read().unwrap();
        let r = q_references(&map, "Point").unwrap();
        let built: Vec<(String, u64, Option<String>)> = r["references"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["kind"] == "construct")
            .map(|x| (
                x["file"].as_str().unwrap().to_string(),
                x["line"].as_u64().unwrap(),
                x["qualifier"].as_str().map(str::to_string),
            ))
            .collect();
        assert_eq!(
            built,
            [
                ("src/main.rs".to_string(), 5, None),
                ("src/main.rs".to_string(), 6, Some("model".to_string())),
                ("src/model.rs".to_string(), 4, None),
            ],
            "{r:#}"
        );
        // a qualifier narrows constructions the way it narrows calls
        let narrowed = q_references(&map, "model::Point").unwrap();
        assert_eq!(narrowed["references"].as_array().unwrap().iter().filter(|x| x["kind"] == "construct").count(), 1);
        let js = q_references(&map, "Widget").unwrap();
        assert!(js["references"].as_array().unwrap().iter().any(|x| x["kind"] == "construct" && x["line"] == 2));
        assert!(md_references(&r).contains("construct"));
    }

    let (_, refs) = tool(&state, "references", json!({"symbol": "Point"}));
    let handle = id_after(&refs, "handle: `");
    let (err, out) = tool(&state, "edit_rename", json!({"result": handle, "to": "Spot", "apply": true}));
    assert!(!err, "{out}");
    let main = read(&dir, "src/main.rs");
    assert!(main.contains("Spot { x: 1 }") && main.contains("model::Spot { x: p.x }"), "{main}");
    assert!(read(&dir, "src/model.rs").contains("    Spot { x: 0 }"));
}
