use super::*;

#[test]
fn a_crate_root_does_not_report_as_an_empty_file() {
    let map = fixture_crate();
    let v = q_index(&map, None);
    let root = v["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "src/lib.rs")
        .expect("lib.rs is mapped");
    // every count the index used to have reads zero here, and the file is
    // the most structural one in the project
    assert_eq!(root["funcs"], 0);
    assert_eq!(root["consts"], 0);
    assert_eq!(root["refs"], 0);
    assert_eq!(root["mods"], 2);
    // checkout + Basket, and the glob as the one name it is certain about
    assert_eq!(root["exports"], 3);

    let md = md_index(&v, &Page::from(&json!({}), INDEX_DEFAULT_ROWS));
    assert!(md.contains("| mods | exp |"), "{md}");
    assert!(md.contains("2 mods, 3 re-exports"), "{md}");
}

#[test]
fn the_structure_columns_stay_off_a_map_with_no_structure() {
    // two zero columns on every row buy nothing; the fixture is a flat tree
    // of plain files with no module declarations and no re-exports
    let md = md_index(
        &q_index(&fixture(), None),
        &Page::from(&json!({}), INDEX_DEFAULT_ROWS),
    );
    assert!(!md.contains("mods"), "{md}");
    assert!(md.contains("| file | lang | funcs | consts | refs | notes |"), "{md}");
}

#[test]
fn the_file_tool_shows_the_structure_a_module_root_is_made_of() {
    let map = fixture_crate();
    let v = q_file(&map, "src/lib.rs").unwrap();
    assert_eq!(
        v["modules"].as_array().unwrap(),
        &vec![json!("store"), json!("api")]
    );
    let md = md_file_structured(&v);
    assert!(md.contains("## modules declared\nstore, api"), "{md}");
    // `pub` distinguishes the published surface from a working import
    assert!(md.contains("pub store (checkout, Basket)"), "{md}");
    assert!(md.contains("pub api"), "{md}");
    // and the same file's entry in the on-disk cache says it too
    let cached = jstr(&v, "markdown");
    assert!(cached.contains("# modules\n    - store\n    - api\n"), "{cached}");
    assert!(cached.contains("L4@pub store (checkout, Basket)"), "{cached}");

    // a plain consumer is not marked
    let api = md_file_structured(&q_file(&map, "src/api.rs").unwrap());
    assert!(api.contains("1 crate::store (Basket)"), "{api}");
    assert!(!api.contains("pub crate::store"), "{api}");
}

// The editor draws one glyph per function from this
#[test]
fn the_file_tool_scores_every_function_it_reports() {
    let dir = std::env::temp_dir().join(format!("ccc-serve-cx-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/shapes.rs"),
        "pub fn flat(n: u64) -> u64 { n }\n\
         pub fn forked(n: u64) -> u64 { if n > 1 { n } else { 0 } }\n\
         pub fn knotted(n: u64) -> u64 {\n\
         \x20   let mut t = 0;\n\
         \x20   for i in 0..n { for j in 0..i { if j > 2 { t += 1; } else if j > 1 { t += 2; } } }\n\
         \x20   if t > 9 { t } else if t > 4 { t + 1 } else { 0 }\n\
         }\n",
    )
    .unwrap();
    let map = MapState::build(&dir).unwrap();
    let v = q_file(&map, "src/shapes.rs").unwrap();
    let funcs = v["funcs"].as_array().unwrap();
    assert_eq!(funcs.len(), 3, "{funcs:#?}");

    let band = |name: &str| -> u64 {
        funcs
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {funcs:#?}"))["complexity_score"]
            .as_u64()
            .unwrap_or_else(|| panic!("{name} carries no band"))
    };
    // a straight-line body is the floor of the scale, not zero
    assert_eq!(band("flat"), 1);
    // and more decisions never score lower than fewer
    assert!(band("forked") > band("flat"), "{funcs:#?}");
    assert!(band("knotted") > band("forked"), "{funcs:#?}");
    for f in funcs {
        let s = f["complexity_score"].as_u64().unwrap();
        assert!((1..=10).contains(&s), "band {s} out of range: {f:#?}");
        // the raw count is what makes the band checkable, so it ships too
        assert!(f["complexity"].as_u64().unwrap() >= 1, "{f:#?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn declared_dependencies_come_from_the_manifests() {
    let map = fixture_imports();
    let deps = q_dependencies(&map, None).unwrap();
    let named = |name: &str| -> Option<Value> {
        deps["external"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == name)
            .cloned()
    };
    assert_eq!(named("globset").unwrap()["version"], "0.4");
    // an inline table yields its version, not its feature list
    assert_eq!(named("serde").unwrap()["version"], "1.0");
    // `[dependencies.tree-sitter]` is a dependency declared as a section
    assert_eq!(named("tree-sitter").unwrap()["kind"], "dependencies");
    assert_eq!(named("tempfile").unwrap()["kind"], "dev-dependencies");
    assert!(md_dependencies(&deps).contains("declared dependencies"));
    // hyphenated crates are written underscored in code
    assert_eq!(map.external_named("tree_sitter").unwrap().name, "tree-sitter");
}

#[test]
fn manifest_parsing_covers_the_other_ecosystems() {
    let dir = std::env::temp_dir().join(format!("ccc-manifests-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("package.json"),
        "{\n  \"name\": \"web\",\n  \"dependencies\": { \"react\": \"^18.0.0\" },\n  \
         \"devDependencies\": { \"vitest\": \"1.2.0\" }\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("go.mod"),
        "module example.com/x\n\ngo 1.22\n\nrequire (\n\tgithub.com/pkg/errors v0.9.1\n)\n\
         require golang.org/x/sync v0.7.0\n",
    )
    .unwrap();
    fs::write(
        dir.join("requirements.txt"),
        "# comment\nrequests==2.31.0\nflask>=3\n-e .\n",
    )
    .unwrap();
    let deps = manifest_deps(&dir);
    let find = |n: &str| deps.iter().find(|d| d.name == n);
    assert_eq!(find("react").unwrap().kind, "dependencies");
    assert_eq!(find("vitest").unwrap().kind, "devDependencies");
    assert_eq!(
        find("github.com/pkg/errors").unwrap().version.as_deref(),
        Some("v0.9.1")
    );
    assert!(find("golang.org/x/sync").is_some());
    assert_eq!(find("requests").unwrap().version.as_deref(), Some("==2.31.0"));
    assert!(find("flask").is_some());
    // editable installs name no distribution
    assert!(!deps.iter().any(|d| d.name.starts_with('-')));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn index_and_find() {
    let map = fixture();
    let idx = q_index(&map, None);
    assert_eq!(idx["totals"]["files"], 2);
    let found = q_find(&map, "char", "any").unwrap();
    assert_eq!(found["count"], 1);
    assert_eq!(found["results"][0]["name"], "charge");
    assert_eq!(found["results"][0]["kind"], "func");
    let none = q_find(&map, "charge", "const").unwrap();
    assert_eq!(none["count"], 0);
    assert!(q_find(&map, "  ", "any").is_err());
}

#[test]
fn index_narrows_to_a_subtree_and_says_so() {
    let map = fixture();
    let idx = q_index(&map, Some("api"));
    assert_eq!(idx["totals"]["files"], 1);
    assert_eq!(idx["files"][0]["path"], "api/main.rs");
    assert_eq!(idx["project_files"], 2);
    let md = idx_md(&idx);
    assert!(md.contains("filtered to `api` - 1 of 2 mapped files"));
    // a prefix must not match a sibling that merely starts the same way
    assert_eq!(q_index(&map, Some("ap"))["totals"]["files"], 0);
    // leading ./ and stray slashes are the same request
    assert_eq!(q_index(&map, Some("./api/"))["totals"]["files"], 1);
    assert_eq!(q_index(&map, Some("  "))["totals"]["files"], 2);
}

#[test]
fn an_index_filter_that_matches_nothing_reports_what_the_map_holds() {
    let map = fixture();
    let md = idx_md(&q_index(&map, Some("services/billing")));
    assert!(md.contains("no mapped files here"));
    assert!(md.contains("api/"), "{md}");
    assert!(md.contains("lib/"), "{md}");
}

// a project of `n` files spread over a splittable tree
fn tree_index(n: usize, dir: &str) -> Value {
    let files: Vec<Value> = (0..n)
        .map(|i| {
            json!({
                "path": format!("{dir}/svc{}/mod{}/f{i}.rs", i % 12, i % 60),
                "language": "rust",
                "funcs": 2, "consts": 1, "refs": 3, "notes": 0,
            })
        })
        .collect();
    json!({
        "root": "big", "generated": "now", "project_files": n,
        "totals": {"files": n, "funcs": 2 * n, "consts": n, "refs": 3 * n, "notes": 0},
        "files": files,
    })
}

#[test]
fn a_project_under_the_ceiling_is_listed_whole() {
    // 900 files is a real project and comfortably inside the ceiling
    let md = idx_md(&tree_index(900, "src"));
    assert!(!md.contains("showing "), "{md}");
    let rows = md.lines().filter(|l| l.starts_with("| src/")).count();
    assert_eq!(rows, 900, "{}", &md[..400.min(md.len())]);
    assert!(md.contains("(900 total)"), "{md}");
    assert!(md.contains("| src/svc0/mod0/f0.rs |"), "{md}");
}

#[test]
fn a_large_index_pages_and_never_summarises_a_directory() {
    let md = idx_md(&tree_index(3_000, "src"));
    // every row is one file
    assert!(!md.contains("rolled up"), "{}", &md[..400]);
    assert!(!md.contains(" files)"), "no row stands for a subtree");
    for l in md.lines().filter(|l| l.starts_with("| src/")) {
        assert!(l.contains(".rs |"), "not a file row: {l}");
    }
    // the headline totals stay exact whatever the page shows
    assert!(md.contains("3000 files"));
    assert!(md.contains("6000 funcs, 3000 consts, 9000 refs, 0 notes"));
    assert!(md.contains("showing 1-"), "{}", &md[..400]);
    assert!(md.contains("pass offset="), "{}", &md[..400]);
    assert!(md.contains("Pass `path`"), "narrowing is still offered");
    assert!(md.lines().count() <= INDEX_LINE_CEILING);
}

#[test]
fn paths_are_listed_in_order_so_offset_walks_the_project() {
    let v = tree_index(3_000, "src");
    let rows = |md: &str| -> Vec<String> {
        md.lines()
            .filter(|l| l.contains(".rs |"))
            .map(str::to_string)
            .collect()
    };
    let first = rows(&idx_md(&v));
    let shown = first.len();
    let second = rows(&md_index(
        &v,
        &Page::from(&json!({"offset": shown}), INDEX_DEFAULT_ROWS),
    ));
    let sorted = |rs: &[String]| {
        let mut s = rs.to_vec();
        s.sort();
        s
    };
    assert_eq!(sorted(&first), first, "page one is in path order");
    assert_eq!(sorted(&second), second, "so is page two");
    // and page two picks up exactly where page one stopped
    assert!(first.last() < second.first(), "pages are contiguous");
}

#[test]
fn the_ceiling_counts_lines_so_path_shape_does_not_decide() {
    let shallow = idx_md(&tree_index(900, "cmd"));
    let deep = idx_md(&tree_index(900, "packages/api/src/main/java/com/acme"));
    for md in [&shallow, &deep] {
        // 900 files plus the table's own header row
        assert_eq!(md.lines().filter(|l| l.starts_with("| ")).count(), 901);
    }
    assert!(deep.len() > shallow.len() * 3 / 2, "the deep one is far wider in bytes");

    // and every answer honours the ceiling, whatever its shape
    for n in [10, 900, 3_000] {
        for dir in ["cmd", "packages/api/src/main/java/com/acme"] {
            let md = idx_md(&tree_index(n, dir));
            assert!(
                md.lines().count() <= INDEX_LINE_CEILING,
                "{n} files under {dir}: {} lines",
                md.lines().count()
            );
        }
    }
}

#[test]
fn index_pages_only_once_the_output_runs_past_the_ceiling() {
    // a flat tree of 3000 files: nothing to roll up, so paging is the only
    // thing left to bound the answer with
    let files: Vec<Value> = (0..3_000)
        .map(|i| {
            json!({
                "path": format!("f{i:04}.rs"), "language": "rust",
                "funcs": 1, "consts": 0, "refs": 3_000 - i, "notes": 0,
            })
        })
        .collect();
    let v = json!({
        "root": "flat", "generated": "now", "project_files": 3_000,
        "totals": {"files": 3_000, "funcs": 3_000, "consts": 0, "refs": 1, "notes": 0},
        "files": files,
    });
    let rows = |md: &str| -> Vec<String> {
        md.lines()
            .filter(|l| l.contains(".rs |"))
            .map(str::to_string)
            .collect()
    };
    let first = md_index(&v, &Page::from(&json!({}), INDEX_DEFAULT_ROWS));
    assert!(first.lines().count() <= INDEX_LINE_CEILING, "{}", first.lines().count());
    let shown = rows(&first).len();
    // the page fills the ceiling rather than a fixed dozen rows
    assert!(shown > INDEX_LINE_CEILING - 20, "only {shown} rows");
    assert!(first.contains(&format!("showing 1-{shown} of 3000")), "{}", &first[..300]);

    // and the rest is reachable, disjoint from the first page
    let second = md_index(
        &v,
        &Page::from(&json!({"offset": shown}), INDEX_DEFAULT_ROWS),
    );
    let (a, b) = (rows(&first), rows(&second));
    assert!(a.iter().all(|r| !b.contains(r)), "pages overlap");
    assert!(second.contains(&format!("showing {}-", shown + 1)), "{}", &second[..300]);

    // a caller wanting less still gets less
    let small = md_index(&v, &Page::from(&json!({"limit": 20}), INDEX_DEFAULT_ROWS));
    assert_eq!(rows(&small).len(), 20);
}

#[test]
fn dependencies_edges_and_per_file() {
    let map = fixture();
    let all = q_dependencies(&map, None).unwrap();
    let edges = all["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["from"], "api/main.rs");
    assert_eq!(edges[0]["to"], "lib/money.rs");
    let per = q_dependencies(&map, Some("lib/money.rs")).unwrap();
    assert_eq!(per["depended_on_by"].as_array().unwrap().len(), 1);
    assert!(per["depends_on"].as_array().unwrap().is_empty());
}

#[test]
fn dependencies_require_evidence_and_cover_type_only_imports() {
    let dir = std::env::temp_dir().join(format!("ccc-deps-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("lib")).unwrap();
    fs::create_dir_all(dir.join("api")).unwrap();
    fs::write(
        dir.join("lib/util.rs"),
        "pub enum Mode { A }\n\
         pub fn shrink(x: u64) -> u64 { x }\n\
         pub fn truncate(s: &str) -> &str { s }\n",
    )
    .unwrap();
    // `shrink(1)` is evidenced by the import; `v.truncate(2)` is a stdlib
    // method that merely shares a name with a util fn - no edge for it.
    // `use util::Mode` alone must still produce a (type-only) edge.
    fs::write(
        dir.join("api/main.rs"),
        "use util::shrink;\n\
         use util::Mode;\n\
         fn a() -> u64 { shrink(1) }\n\
         fn b(mut v: Vec<u64>) { v.truncate(2); }\n",
    )
    .unwrap();
    let map = MapState::build(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);

    let all = q_dependencies(&map, None).unwrap();
    let edges = all["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["from"], "api/main.rs");
    assert_eq!(edges[0]["to"], "lib/util.rs");
    let symbols: Vec<&str> = edges[0]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert!(symbols.contains(&"shrink"));
    assert!(symbols.contains(&"Mode"));
    assert!(!symbols.contains(&"truncate"));
    let excluded: Vec<&str> = all["excluded_symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert_eq!(excluded, vec!["truncate"]);
}

#[test]
fn dependencies_resolve_through_facade_reexports() {
    let dir = std::env::temp_dir().join(format!("ccc-facade-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("pkg")).unwrap();
    fs::write(dir.join("pkg/impl.py"), "def work():\n    return 1\n").unwrap();
    fs::write(dir.join("pkg/__init__.py"), "from pkg.impl import work\n").unwrap();
    // `pkg.work()` names the facade (pkg/__init__.py), which re-exports
    // `work` from pkg/impl.py - the call must resolve through the hop
    fs::write(
        dir.join("app.py"),
        "import pkg\n\ndef go():\n    return pkg.work()\n",
    )
    .unwrap();
    let map = MapState::build(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);

    let all = q_dependencies(&map, None).unwrap();
    let has_edge = |from: &str, to: &str, sym: &str| {
        all["edges"].as_array().unwrap().iter().any(|e| {
            e["from"] == from
                && e["to"] == to
                && e["symbols"].as_array().unwrap().iter().any(|s| s == sym)
        })
    };
    assert!(has_edge("app.py", "pkg/__init__.py", "pkg"));
    assert!(has_edge("pkg/__init__.py", "pkg/impl.py", "work"));
    assert!(has_edge("app.py", "pkg/impl.py", "work"));
}

#[test]
fn file_lookup_and_suffix() {
    let map = fixture();
    let f = q_file(&map, "lib/money.rs").unwrap();
    assert_eq!(f["funcs"].as_array().unwrap().len(), 2);
    assert!(f["markdown"].as_str().unwrap().contains("# const"));
    // unique suffix works, junk errors with suggestions
    assert!(q_file(&map, "money.rs").is_ok());
    assert!(q_file(&map, "nope.rs").is_err());
}

#[test]
fn notes_filtering() {
    let map = fixture();
    assert_eq!(q_notes(&map, None)["count"], 1);
    assert_eq!(q_notes(&map, Some("TODO"))["count"], 1);
    assert_eq!(q_notes(&map, Some("FIXME"))["count"], 0);
}

#[test]
fn watcher_detects_edits_adds_and_deletes() {
    let dir = std::env::temp_dir().join(format!("ccc-watch-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.rs"), "fn one() {}\n").unwrap();

    let state = RwLock::new(MapState::build(&dir).unwrap());
    assert!(check_and_rebuild(&state, &dir).unwrap().is_none());
    // the change found, and the map it makes swapped in
    let next = || {
        let (fp, caches, delta) = check_and_rebuild(&state, &dir).unwrap().expect("a change");
        let names: Vec<String> = caches.iter().flat_map(|c| c.funcs.iter().map(|f| f.name.clone())).collect();
        swap_in(&state, Fresh::of(&dir, fp, caches));
        (names, delta)
    };

    // appended function shows up in the fresh map
    fs::write(dir.join("a.rs"), "fn one() {}\nfn two() {}\n").unwrap();
    assert_eq!(next(), (vec!["one".to_string(), "two".to_string()], 1));

    // a file added is parsed, and the one beside it kept as it was read
    fs::write(dir.join("b.rs"), "fn three() {}\n").unwrap();
    assert_eq!(next().0, ["one", "two", "three"]);

    // and deleted again
    fs::remove_file(dir.join("b.rs")).unwrap();
    assert_eq!(next(), (vec!["one".to_string(), "two".to_string()], 1));
    assert!(check_and_rebuild(&state, &dir).unwrap().is_none());

    let _ = fs::remove_dir_all(&dir);
}
