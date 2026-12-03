use super::*;
use ccc_lang::extract::TOP_LEVEL;
use crate::scan;

fn graph_of(caches: &[FileCache]) -> Graph<'_> {
    build_graph(caches, &ContractIndex::build(caches, &[]))
}

// the call graph follows an rpc from a typescript client, through the
// schema, into the go handler
#[test]
fn an_rpc_is_a_path_through_the_schema_between_languages() {
    let (_dir, caches) = map(
        "rpc-graph",
        &[
            ("proto/billing.proto", "syntax = \"proto3\";\npackage acme.billing.v1;\nmessage CreateInvoiceRequest { string customer = 1; }\nmessage Invoice { string id = 1; }\nservice Billing { rpc CreateInvoice(CreateInvoiceRequest) returns (Invoice); }\n"),
            ("svc/server.go", "package svc\nimport billingv1 \"github.com/acme/gen/acme/billing/v1\"\ntype server struct{}\nfunc (s *server) CreateInvoice(ctx context.Context, req *billingv1.CreateInvoiceRequest) (*billingv1.Invoice, error) {\n\treturn nil, nil\n}\n"),
            (
                "web/charge.ts",
                "import { BillingClient } from \"./gen/billing_grpc_pb\";\n\
                 export function charge() {\n\
                 \x20 const client = new BillingClient(\"addr\");\n\
                 \x20 client.createInvoice({});\n\
                 }\n",
            ),
        ],
    );
    let g = graph_of(&caches);
    let at = |file: &str, name: &str| {
        (0..g.nodes.len())
            .find(|&i| g.file(i) == file && g.name(i) == name)
            .unwrap_or_else(|| panic!("no node {name} in {file}"))
    };
    let (client, schema, handler) = (
        at("web/charge.ts", "charge"),
        at("proto/billing.proto", "CreateInvoice"),
        at("svc/server.go", "CreateInvoice"),
    );
    assert_eq!(g.out[client], BTreeSet::from([schema]));
    assert_eq!(g.out[schema], BTreeSet::from([handler]));
}

// `tag` must be unique per test: these run in parallel in one process
fn map(tag: &str, files: &[(&str, &str)]) -> (tempdir::Dir, Vec<FileCache>) {
    let dir = tempdir::Dir::new(tag);
    for (path, content) in files {
        let to = dir.path().join(path);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&to, content).unwrap();
    }
    let found = scan::collect_files(dir.path()).unwrap();
    let caches = scan::build_caches(dir.path(), &found);
    (dir, caches)
}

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

// The Complexity panel filters this list rather than reading a ranking, so
// it needs every function present, each with the two axes it filters on.
#[test]
fn the_complexity_table_carries_every_function_with_its_band_and_arity() {
    let (dir, caches) = map(
        "cxtable",
        &[
            (
                "src/lib.rs",
                "pub fn flat() -> u64 { 0 }\n\
                 pub fn one(a: u64) -> u64 { if a > 0 { a } else { 0 } }\n\
                 pub fn two(a: u64, b: u64) -> u64 { a + b }\n\
                 pub fn many(a: u64, b: u64, c: u64, d: u64) -> u64 { a + b + c + d }\n",
            ),
            (
                "src/lib_test.rs",
                "#[test]\nfn checks() { assert_eq!(1, 1); }\n",
            ),
        ],
    );
    let v = insights(&caches, dir.path(), "demo", "ts", None);
    let rows = v["complexity"]["functions"].as_array().unwrap();
    let row = |name: &str| {
        rows.iter()
            .find(|r| r["function"] == name)
            .unwrap_or_else(|| panic!("no {name} in {rows:#?}"))
    };

    // arity is the parameter count, named
    assert_eq!(row("flat")["arity"], "niladic");
    assert_eq!(row("one")["arity"], "monadic");
    assert_eq!(row("two")["arity"], "dyadic");
    assert_eq!(row("many")["arity"], "variadic");
    assert_eq!(row("many")["params"], 4);

    // the band travels with the raw count that produced it
    assert_eq!(row("flat")["score"], 1);
    assert_eq!(row("flat")["complexity"], 1);
    assert!(
        row("one")["score"].as_u64().unwrap() > row("flat")["score"].as_u64().unwrap(),
        "a branch has to outscore a straight line"
    );

    // tests are measured but flagged, so the panel can default to hiding them
    assert_eq!(row("checks")["test"], true);
    assert_eq!(row("flat")["test"], false);

    // ranked worst-first, so a cap keeps the end of the list anyone wants
    let scores: Vec<u64> = rows.iter().map(|r| r["complexity"].as_u64().unwrap()).collect();
    assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?} is not ranked");
    assert_eq!(v["complexity"]["total"], rows.len());
    assert_eq!(v["complexity"]["truncated"], false);
}

#[test]
fn call_graph_resolves_same_file_and_evidenced_cross_file() {
    let (dir, caches) = map("xfile", &[
        (
            "src/lib.rs",
            "pub fn helper(x: u64) -> u64 { x + 1 }\n\
             pub fn charge(x: u64) -> u64 { helper(x) }\n",
        ),
        (
            "src/main.rs",
            "use crate::lib::charge;\n\
             fn main() { let _ = charge(1); }\n",
        ),
    ]);
    let g = graph_of(&caches);
    let pos = |name: &str| (0..g.nodes.len()).find(|&i| g.name(i) == name).unwrap();
    // same-file edge from `refs`
    assert!(g.out[pos("charge")].contains(&pos("helper")));
    // cross-file edge, evidenced by the `use`
    assert!(g.out[pos("main")].contains(&pos("charge")));
    // and nothing calls main
    assert!(g.into[pos("main")].is_empty());
    drop(dir);
}

#[test]
fn unevidenced_name_collisions_produce_no_edge() {
    // `run` is defined in two files and called with no qualifier or import
    let (dir, caches) = map("collide", &[
        ("src/a.rs", "pub fn run() -> u8 { 1 }\n"),
        ("src/b.rs", "pub fn run() -> u8 { 2 }\n"),
        ("src/c.rs", "fn go() -> u8 { run() }\n"),
    ]);
    let g = graph_of(&caches);
    let go = (0..g.nodes.len()).find(|&i| g.name(i) == "go").unwrap();
    assert!(
        g.out[go].is_empty(),
        "an ambiguous call must not invent an edge"
    );
    drop(dir);
}

#[test]
fn module_scope_calls_make_a_python_entry_point_a_caller() {
    // The shape every Python CLI has. `__main__.py` does its work at the
    // top level, so the extractor attributes the call to module scope
    // rather than to a function - and with no node for that scope the call
    // used to be dropped, leaving `main` reading as uncalled.
    let (dir, caches) = map("pymain", &[
        (
            "mypkg/cli.py",
            "def parse(argv):\n    return argv\n\n\ndef main(argv=None):\n    return parse(argv)\n",
        ),
        (
            "mypkg/__main__.py",
            "from mypkg.cli import main\n\nraise SystemExit(main())\n",
        ),
    ]);
    let g = graph_of(&caches);
    let pos = |name: &str| (0..g.nodes.len()).find(|&i| g.name(i) == name).unwrap();
    let (top, main) = (pos(TOP_LEVEL), pos("main"));
    assert!(g.is_module(top));
    assert_eq!(g.file(top), "mypkg/__main__.py");
    assert!(g.out[top].contains(&main));
    assert_eq!(g.into[main], BTreeSet::from([top]));
    assert_eq!(g.call_sites[main], 1);
    // nothing runs a module, so it is the entry point a flame graph of a
    // Python package should be rooted at
    assert!(g.is_root(top));
    // but it is not a definition: nobody wrote it, so it is not a thing to
    // lint, rank or recommend a test for
    let (rows, _) = lints(&g);
    assert!(rows.iter().all(|r| r["function"] != TOP_LEVEL));
    drop(dir);
}

#[test]
fn a_package_facade_import_reaches_the_module_that_defines_the_name() {
    let (dir, caches) = map("pyfacade", &[
        ("mypkg/cli.py", "def run():\n    return 1\n"),
        ("mypkg/__init__.py", "from .cli import run\n\n__all__ = [\"run\"]\n"),
        ("mypkg/app.py", "from mypkg import run\n\n\ndef go():\n    return run()\n"),
    ]);
    let g = graph_of(&caches);
    let pos = |name: &str| (0..g.nodes.len()).find(|&i| g.name(i) == name).unwrap();
    assert!(g.out[pos("go")].contains(&pos("run")));
    drop(dir);
}

#[test]
fn a_package_root_defining_the_same_name_does_not_blur_a_direct_import() {
    // this is a very specific test for a problem I encountered this week :(
    let (dir, caches) = map("pyspecific", &[
        ("mypkg/cli.py", "def run():\n    return 1\n"),
        ("mypkg/__init__.py", "def run():\n    return 2\n"),
        (
            "mypkg/app.py",
            "from mypkg.cli import run\n\n\ndef go():\n    return run()\n",
        ),
    ]);
    let g = graph_of(&caches);
    let cli = caches.iter().position(|c| c.rel_path.ends_with("cli.py")).unwrap();
    let go = (0..g.nodes.len()).find(|&i| g.name(i) == "go").unwrap();
    let called: Vec<String> = g.out[go].iter().map(|&i| g.file(i)).collect();
    assert_eq!(called, vec![crate::paths::path_str(&caches[cli].rel_path)]);
    drop(dir);
}

#[test]
fn cross_file_calls_resolve_in_the_newly_added_languages() {
    // each pair is written so the call can only resolve through evidence
    struct Pair {
        tag: &'static str,
        files: &'static [(&'static str, &'static str)],
        caller: &'static str,
        callee: &'static str,
    }
    const PAIRS: &[Pair] = &[
        Pair {
            tag: "xcs",
            files: &[
                (
                    "lib/Money.cs",
                    "namespace Lib { public class Money { public static int Charge(int c) { return c; } } }\n",
                ),
                (
                    "api/Api.cs",
                    "using Lib;\nnamespace Api { public class Handler { public int Handle() { return Money.Charge(100); } } }\n",
                ),
            ],
            caller: "Handle",
            callee: "Charge",
        },
        Pair {
            tag: "xzig",
            files: &[
                ("money.zig", "pub fn charge(cents: u32) u32 {\n    return cents;\n}\n"),
                (
                    "api.zig",
                    "const money = @import(\"money.zig\");\n\npub fn handle() u32 {\n    return money.charge(100);\n}\n",
                ),
            ],
            caller: "handle",
            callee: "charge",
        },
        Pair {
            tag: "xodin",
            files: &[
                ("money/money.odin", "package money\n\ncharge :: proc(cents: int) -> int {\n    return cents\n}\n"),
                (
                    "api/api.odin",
                    "package api\n\nimport \"money\"\n\nhandle :: proc() -> int {\n    return money.charge(100)\n}\n",
                ),
            ],
            caller: "handle",
            callee: "charge",
        },
    ];

    for pair in PAIRS {
        let (dir, caches) = map(pair.tag, pair.files);
        let g = graph_of(&caches);
        let pos = |name: &str| {
            (0..g.nodes.len())
                .find(|&i| g.name(i) == name)
                .unwrap_or_else(|| panic!("{}: no `{name}`", pair.tag))
        };
        let (from, to) = (pos(pair.caller), pos(pair.callee));
        assert!(
            g.out[from].contains(&to),
            "{}: `{}` -> `{}` did not resolve across files",
            pair.tag, pair.caller, pair.callee
        );
        assert_eq!(g.into[to].len(), 1, "{}: caller count", pair.tag);
        drop(dir);
    }
}

#[test]
fn a_call_is_credited_to_the_definition_whose_body_spans_it() {
    // interface method and class mehtods share names so ended up resolving 
    // which was hit first... wrong
    let (dir, caches) = map("overload", &[(
        "src/pay.cs",
        "public interface ICharger { int Pay(int a); }\n\
         public class Payer : ICharger {\n\
         \x20   public int Pay(int a) { return Settle(a); }\n\
         \x20   private int Settle(int a) { return a; }\n\
         }\n",
    )]);
    let g = graph_of(&caches);
    let at = |line: usize| {
        (0..g.nodes.len())
            .find(|&i| g.func(i).line == line)
            .unwrap_or_else(|| panic!("nothing defined on line {line}"))
    };
    let settle = (0..g.nodes.len()).find(|&i| g.name(i) == "Settle").unwrap();
    assert!(g.out[at(3)].contains(&settle), "the class body makes the call");
    assert!(g.out[at(1)].is_empty(), "the interface declaration makes none");
    assert_eq!(g.into[settle].len(), 1);
    drop(dir);
}

#[test]
fn an_include_makes_the_included_file_s_definitions_resolvable() {
    let cases: &[(&str, &[(&str, &str)])] = &[
        (
            "incc",
            &[
                ("money.c", "int charge(int cents) { return cents; }\n"),
                ("api.c", "#include \"money.h\"\nint handle(void) { return charge(100); }\n"),
            ],
        ),
        (
            "inccpp",
            &[
                ("money.cpp", "int charge(int cents) { return cents; }\n"),
                ("api.cpp", "#include \"money.h\"\nint handle() { return charge(100); }\n"),
            ],
        ),
    ];
    for (tag, files) in cases {
        let (dir, caches) = map(tag, files);
        let g = graph_of(&caches);
        let pos = |name: &str| {
            (0..g.nodes.len())
                .find(|&i| g.name(i) == name)
                .unwrap_or_else(|| panic!("{tag}: no `{name}`"))
        };
        assert!(
            g.out[pos("handle")].contains(&pos("charge")),
            "{tag}: the call did not resolve through the include"
        );
        drop(dir);
    }
}

#[test]
fn flame_values_nest_and_recursion_is_cut() {
    let (dir, caches) = map("flame", &[(
        "src/lib.rs",
        "fn leaf() -> u8 { 1 }\n\
         fn mid() -> u8 { leaf() }\n\
         fn top() -> u8 { mid() }\n\
         fn spin(n: u8) -> u8 { spin(n) }\n",
    )]);
    let g = graph_of(&caches);
    let mut budget = FLAME_NODES;
    let roots: Vec<usize> = (0..g.nodes.len()).filter(|&i| g.is_root(i)).collect();
    let ctx = service_ctx(&g, dir.path());
    let (tree, _) = flame(&g, &ctx, &roots, &mut budget);
    let top = tree.iter().find(|n| n["name"] == "top").unwrap();
    // top -> mid -> leaf, so the root covers three frames
    assert_eq!(top["value"], 3);
    assert_eq!(top["children"][0]["name"], "mid");
    assert_eq!(top["children"][0]["children"][0]["name"], "leaf");
    // self-recursion terminates rather than expanding forever
    let spin = tree.iter().find(|n| n["name"] == "spin").unwrap();
    assert_eq!(spin["value"], 2);
    assert_eq!(spin["children"][0]["recursive"], true);
    drop(dir);
}

#[test]
fn lints_fire_with_evidence_and_skip_tests() {
    let (dir, caches) = map("lints", &[
        (
            "src/hot.cpp",
            // leaks (malloc, no free) and nests three loops deep
            "void work(int n) {\n\
             \x20 char* p = (char*)malloc(n);\n\
             \x20 for (int i = 0; i < n; i++) {\n\
             \x20   for (int j = 0; j < n; j++) {\n\
             \x20     for (int k = 0; k < 4; k++) { use(p, i, j, k); }\n\
             \x20   }\n\
             \x20 }\n\
             }\n",
        ),
        (
            "src/hot_test.cpp",
            "void t() { char* q = (char*)malloc(4); }\n",
        ),
    ]);
    let g = graph_of(&caches);
    let (found, _) = lints(&g);
    let rules: Vec<&str> = found.iter().map(|f| f["rule"].as_str().unwrap()).collect();
    assert!(rules.contains(&"leak-risk"), "{rules:?}");
    assert!(rules.contains(&"deep-loop-nest"), "{rules:?}");
    // the innermost `k < 4` loop has a literal bound the others lack
    assert!(rules.contains(&"unroll-candidate"), "{rules:?}");
    // findings cite a real location
    let leak = found.iter().find(|f| f["rule"] == "leak-risk").unwrap();
    assert_eq!(leak["file"], "src/hot.cpp");
    assert_eq!(leak["function"], "work");
    assert!(leak["message"].as_str().unwrap().contains("malloc"));
    // the test file is skipped entirely
    assert!(
        !found.iter().any(|f| f["file"] == "src/hot_test.cpp"),
        "test files must not raise lints"
    );
    drop(dir);
}

#[test]
fn a_release_discharges_every_acquire_that_calls_for_it() {
    let (dir, caches) = map("leakpairs", &[
        (
            "svc/main.go",
            "func openFile(p string) error {\n\
             \x20 f, err := os.OpenFile(p, os.O_RDWR, 0644)\n\
             \x20 if err != nil { return err }\n\
             \x20 defer f.Close()\n\
             \x20 return nil\n\
             }\n\
             func dial(a string) error {\n\
             \x20 c, err := net.Dial(\"tcp\", a)\n\
             \x20 if err != nil { return err }\n\
             \x20 defer c.Close()\n\
             \x20 return nil\n\
             }\n\
             func timer() {\n\
             \x20 t := time.NewTimer(time.Second)\n\
             \x20 defer t.Stop()\n\
             }\n\
             func aliased(p string) error {\n\
             \x20 f, err := os.OpenFile(p, os.O_RDWR, 0644)\n\
             \x20 if err != nil { return err }\n\
             \x20 r := f\n\
             \x20 defer r.Close()\n\
             \x20 return nil\n\
             }\n\
             func leaks(p string) error {\n\
             \x20 f, err := os.Open(p)\n\
             \x20 _ = f\n\
             \x20 return err\n\
             }\n",
        ),
        (
            "svc/alloc.cpp",
            "void ok(int n) {\n\
             \x20 char* p = (char*)calloc(n, 1);\n\
             \x20 free(p);\n\
             }\n",
        ),
        (
            "svc/db.py",
            "def ok(dsn):\n\
             \x20   c = connect(dsn)\n\
             \x20   c.close()\n\
             \x20   return 1\n",
        ),
    ]);
    let g = graph_of(&caches);
    let (found, _) = lints(&g);
    let leaks: Vec<&str> = found
        .iter()
        .filter(|f| f["rule"] == "leak-risk")
        .map(|f| f["function"].as_str().unwrap())
        .collect();
    // the paired acquires are clean, whichever pair names their release,
    // and whether the handle is deferred directly or through an alias
    assert_eq!(leaks, vec!["leaks"], "only the unpaired acquire may fire");
    // and the one real finding still names the acquire that needs closing
    let leak = found.iter().find(|f| f["rule"] == "leak-risk").unwrap();
    assert!(leak["message"].as_str().unwrap().contains("unreleased `Open`"));
    assert!(leak["hint"].as_str().unwrap().contains("`Close`"));
    drop(dir);
}

// `.ccc/map.json` is the source of truth for the service tab: its globs
// group the files, and its `deps` are edges of the same graph
#[test]
fn map_json_drives_services_deps_and_orphans() {
    let (dir, caches) = map(
        "changescfg",
        &[
            (
                ".ccc/map.json",
                r#"{"services":{"auth":["auth/**"],"billing":["billing/**"],"gateway":["gateway/**"]},
                        "relatives":{"gateway":["auth"]}}"#,
            ),
            ("auth/lib.rs", "pub fn verify(t: &str) -> bool { !t.is_empty() }\n"),
            ("billing/charge.rs", "pub fn charge(c: u64) -> u64 { c }\n"),
            (
                "gateway/main.rs",
                "use crate::charge::charge;\nfn handle() -> u64 { charge(1) }\n",
            ),
            // matches no glob - must not disappear silently ("vendor" and
            // friends would not do: `scan` skips those directories outright)
            ("tools/codegen.rs", "pub fn helper() -> u64 { 7 }\n"),
        ],
    );
    let g = graph_of(&caches);
    let s = services(&g, &service_ctx(&g, dir.path()));

    assert_eq!(s["source"], ".ccc/map.json");
    let names: Vec<&str> = s["services"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["auth", "billing", "gateway"]);

    let edge = |from: &str, to: &str| {
        s["edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["from"] == from && e["to"] == to)
            .unwrap_or_else(|| panic!("missing {from} -> {to} edge"))
            .clone()
    };
    // detected from the call graph
    let detected = edge("gateway", "billing");
    assert_eq!(detected["declared"], false);
    assert_eq!(detected["symbols"][0], "charge");
    // declared in map.json: an edge of the same graph, flagged as declared
    let declared = edge("gateway", "auth");
    assert_eq!(declared["declared"], true);
    assert!(declared["symbols"].as_array().unwrap().is_empty());

    // a file matching no glob is reported, not dropped
    assert_eq!(
        s["unassigned_files"].as_array().unwrap(),
        &vec![json!("tools/codegen.rs")]
    );
    drop(dir);
}

// one flame graph per service that declares deps, with the frames a call
// reached by leaving its caller's service marked
#[test]
fn flame_groups_follow_declared_relatives_and_mark_crossings() {
    let (dir, caches) = map(
        "flamedeps",
        &[
            (
                ".ccc/map.json",
                r#"{"services":{"gateway":["gateway/**"],"billing":["billing/**"],"store":["store/**"]},
                        "relatives":{"gateway":["billing"]}}"#,
            ),
            ("store/db.rs", "pub fn fetch(id: u64) -> u64 { id }
"),
            (
                "billing/charge.rs",
                "pub fn charge(id: u64) -> u64 { store::fetch(id) }
",
            ),
            (
                "gateway/main.rs",
                "fn handle(id: u64) -> u64 { billing::charge(id) }
",
            ),
        ],
    );
    let v = insights(&caches, dir.path(), "demo", "ts", None);

    // the analysis reports its own cost
    assert!(v["took_ns"].as_u64().unwrap() > 0, "took_ns must be measured");

    let groups = v["flame"]["groups"].as_array().unwrap();
    let names: Vec<&str> = groups.iter().map(|g| g["service"].as_str().unwrap()).collect();
    // the whole map, then one per `deps` key - not per service
    assert_eq!(names, vec!["(whole map)", "gateway"]);
    assert_eq!(groups[1]["declares"][0], "billing");

    // gateway's tree crosses into billing and on into store
    fn walk(n: &Value, out: &mut Vec<(String, bool, String)>) {
        out.push((
            n["name"].as_str().unwrap_or("").to_string(),
            n["crosses"].as_bool().unwrap_or(false),
            n["service"].as_str().unwrap_or("").to_string(),
        ));
        for c in n["children"].as_array().into_iter().flatten() {
            walk(c, out);
        }
    }
    let mut frames = Vec::new();
    for r in groups[1]["roots"].as_array().unwrap() {
        walk(r, &mut frames);
    }
    assert_eq!(
        frames,
        vec![
            ("handle".into(), false, "gateway".into()),
            ("charge".into(), true, "billing".into()),
            ("fetch".into(), true, "store".into()),
        ],
        "each hop out of a service must be marked"
    );
}

// the explore view needs the calls that carry each hop, not just its name
#[test]
fn service_edges_carry_their_call_sites() {
    let (dir, caches) = map(
        "explore",
        &[
            (
                ".ccc/map.json",
                r#"{"services":{"gateway":["gateway/**"],"billing":["billing/**"]}}"#,
            ),
            (
                "billing/charge.rs",
                "pub fn charge(id: u64) -> u64 { id }
pub fn helper() -> u64 { 1 }
",
            ),
            (
                "gateway/main.rs",
                "fn handle(id: u64) -> u64 { billing::charge(id) }
",
            ),
        ],
    );
    let g = graph_of(&caches);
    let s = services(&g, &service_ctx(&g, dir.path()));
    let edge = s["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["from"] == "gateway" && e["to"] == "billing")
        .expect("gateway -> billing");
    let site = &edge["sites"][0];
    assert_eq!(site["symbol"], "charge");
    assert_eq!(site["caller"], "handle");
    assert_eq!(site["target_file"], "billing/charge.rs");
    assert_eq!(site["caller_file"], "gateway/main.rs");
    // an untouched function in the target is not listed as invoked
    assert!(!edge["symbols"].as_array().unwrap().iter().any(|x| x == "helper"));
    drop(dir);
}

// The recommendation follows the measurements: a nested-loop function is a perf target, a
// cross-service boundary a contract target, an orchestrator an integration target.
#[test]
fn test_targets_pick_the_kind_the_signals_justify() {
    let (dir, caches) = map(
        "targets",
        &[
            (
                ".ccc/map.json",
                r#"{"services":{"gateway":["gateway/**"],"billing":["billing/**"]}}"#,
            ),
            (
                "billing/charge.rs",
                // nested loops: a cost question, not a correctness one
                "pub fn tally(rows: &[u64]) -> u64 {\n\
                 \x20   let mut t = 0;\n\
                 \x20   for a in rows { for b in rows { for c in rows { t += a + b + c; } } }\n\
                 \x20   t\n\
                 }\n\
                 pub fn charge(id: u64) -> u64 { id }\n",
            ),
            (
                "gateway/main.rs",
                "fn handle(id: u64) -> u64 { billing::charge(id) }\n",
            ),
        ],
    );
    let v = insights(&caches, dir.path(), "demo", "ts", None);
    let t = &v["test_targets"];
    let find = |name: &str| {
        t["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["function"] == name)
            .unwrap_or_else(|| panic!("no target for {name}"))
            .clone()
    };

    // three nested loops -> benchmark it
    let tally = find("tally");
    assert_eq!(tally["kind"], "perf-test");
    assert_eq!(tally["signals"]["loop_depth"], 3);
    assert!(tally["suggest"].as_str().unwrap().contains("nested loop"));

    // called from another service -> pin the contract
    let charge = find("charge");
    assert_eq!(charge["kind"], "contract-test");
    assert!(
        charge["suggest"].as_str().unwrap().contains("gateway depends on it"),
        "{}", charge["suggest"]
    );

    // every recommendation cites the numbers behind it
    for x in t["targets"].as_array().unwrap() {
        assert!(!x["signals"]["complexity"].is_null());
        assert!(!x["suggest"].as_str().unwrap().is_empty());
        assert!(["smoke-test", "integration-test", "contract-test",
                 "perf-test", "load-test"]
            .contains(&x["kind"].as_str().unwrap()));
    }
    // and the rubric that produced them ships alongside
    assert_eq!(t["rubric"].as_array().unwrap().len(), 5);
    assert_eq!(t["summary"]["untested"], t["summary"]["functions"]);
    drop(dir);
}

// a language's semantics change the advice, not just the kind
#[test]
fn language_semantics_sharpen_the_suggestion() {
    let (dir, caches) = map(
        "semantics",
        &[
            // non-trivial on purpose: a one-line uncalled leaf is filtered
            // out as noise before it ever reaches a recommendation
            (
                "src/io.rs",
                "pub fn load(p: &str) -> Result<u64, String> {\n\
                 \x20   if p.is_empty() { return Err(\"empty\".into()); }\n\
                 \x20   let mut n = 0;\n\
                 \x20   for c in p.chars() { n += c as u64; }\n\
                 \x20   Ok(n)\n\
                 }\n",
            ),
            (
                "app/loose.py",
                "def blend(a, b):\n\
                 \x20   if a > b:\n\
                 \x20       return a - b\n\
                 \x20   total = 0\n\
                 \x20   for x in range(b):\n\
                 \x20       total += x\n\
                 \x20   return total\n",
            ),
        ],
    );
    let v = insights(&caches, dir.path(), "demo", "ts", None);
    let of = |name: &str| {
        v["test_targets"]["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["function"] == name)
            .unwrap()
            .clone()
    };
    let joined = |x: &Value| {
        x["semantics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    assert!(joined(&of("load")).contains("error path"), "{}", joined(&of("load")));
    // an untyped language has no compiler checking the shape
    assert!(joined(&of("blend")).contains("no compiler-checked signature"));
    drop(dir);
}

// per-service flame graphs are only worth drawing when "service" means
// something; the one-unit-per-file fallback would redraw the same tree
#[test]
fn per_file_grouping_does_not_fan_out_flame_graphs() {
    let (dir, caches) = map(
        "perfile",
        &[
            ("a.rs", "pub fn one() -> u64 { 1 }\n"),
            ("b.rs", "pub fn two() -> u64 { 2 }\n"),
        ],
    );
    let v = insights(&caches, dir.path(), "demo", "ts", None);
    assert!(v["services"]["source"].as_str().unwrap().starts_with("one unit per file"));
    let names: Vec<&str> = v["flame"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["service"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["(whole map)"], "no per-file flame explosion");
    drop(dir);
}

// Declaring a dependency in map.json must never stand in for analysing it
#[test]
fn declared_relatives_are_still_resolved_not_skipped() {
    let (dir, caches) = map(
        "declared",
        &[
            (
                ".ccc/map.json",
                r#"{"services":{"gateway":["gateway/**"],"auth":["auth/**"],"queue":["queue/**"]},
                        "relatives":{"gateway":["auth","queue"]}}"#,
            ),
            ("auth/lib.rs", "pub fn verify(t: &str) -> bool { !t.is_empty() }\n"),
            // traversed, declared, and genuinely uncallable
            ("queue/worker.rs", "pub fn consume(job: u64) -> u64 { job }\n"),
            (
                "gateway/main.rs",
                "fn handle(t: &str) -> bool { auth::verify(t) }\n",
            ),
        ],
    );
    let g = graph_of(&caches);
    let s = services(&g, &service_ctx(&g, dir.path()));
    let edge = |to: &str| {
        s["edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["from"] == "gateway" && e["to"] == to)
            .unwrap_or_else(|| panic!("no gateway -> {to} edge"))
            .clone()
    };

    // declared AND resolved: both facts true, and the call sites are there
    // for the explore view to drill into
    let a = edge("auth");
    assert_eq!(a["declared"], true);
    assert_eq!(a["detected"], true, "a declared dep must still be analysed");
    assert_eq!(a["symbols"][0], "verify");
    assert_eq!(a["sites"][0]["symbol"], "verify");
    assert_eq!(a["sites"][0]["caller"], "handle");

    // declared with nothing to find: the edge still exists, but says so
    let q = edge("queue");
    assert_eq!(q["declared"], true);
    assert_eq!(q["detected"], false);
    assert!(q["sites"].as_array().unwrap().is_empty());
    drop(dir);
}

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

// given what changed on this branch, uncommitted work included, which tests must run, and where
// does nothing cover the change at all?
#[test]
fn test_triggers_follow_the_diff_through_the_call_graph() {
    let (dir, _) = map(
        "triggers",
        &[
            ("src/money.rs", "pub fn fee() -> u64 { 30 }\npub fn charge(c: u64) -> u64 { c + fee() }\n"),
            ("src/api.rs", "use crate::money::charge;\npub fn handle() -> u64 { charge(1) }\n"),
            // covers `handle`, which sits one hop above `charge`
            ("tests/api_test.rs", "#[test]\nfn handles_a_request() { assert!(api::handle() > 0); }\n"),
            // covers `charge` directly
            ("tests/money_test.rs", "#[test]\nfn charges_with_fee() { assert_eq!(money::charge(1), 31); }\n"),
        ],
    );
    let d = dir.path();
    run_git(d, &["init", "-q", "-b", "main"]);
    run_git(d, &["add", "-A"]);
    run_git(d, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false",
                 "commit", "-qm", "base"]);
    // a branch off main, so origin/main is absent but `main` resolves
    run_git(d, &["checkout", "-q", "-b", "work"]);

    // an UNCOMMITTED edit to `fee`, the deepest function
    std::fs::write(
        d.join("src/money.rs"),
        "pub fn fee() -> u64 { 45 }\npub fn charge(c: u64) -> u64 { c + fee() }\n",
    )
    .unwrap();

    let files = scan::collect_files(d).unwrap();
    let caches = scan::build_caches(d, &files);
    let v = insights(&caches, d, "demo", "ts", None);
    let t = &v["test_triggers"];

    assert_eq!(t["available"], true, "{}", t["reason"]);
    // the uncommitted edit is in the diff, and called out as uncommitted
    assert_eq!(t["uncommitted_files"], json!(["src/money.rs"]));
    // the change set lives in exactly one place
    let changed: Vec<&str> = v["changes"]["changed_functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["function"].as_str().unwrap())
        .collect();
    assert!(changed.contains(&"fee"), "{changed:?}");
    assert!(
        t["changed_functions"].is_null() && t["changed_files"].is_null(),
        "test_triggers must cite the change set, not restate it"
    );

    // both tests trigger: one names `fee`'s caller chain directly, the
    // other reaches it from further up
    let run: BTreeMap<&str, u64> = t["run"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["test"].as_str().unwrap(), r["distance"].as_u64().unwrap()))
        .collect();
    assert!(run.contains_key("charges_with_fee"), "{run:?}");
    assert!(run.contains_key("handles_a_request"), "{run:?}");
    // `handle` is further from `fee` than `charge` is
    assert!(
        run["handles_a_request"] > run["charges_with_fee"],
        "distance must grow with call hops: {run:?}"
    );

    // and a runnable command that names them
    let cmd = t["commands"][0]["command"].as_str().unwrap();
    assert!(cmd.starts_with("cargo test -- "), "{cmd}");
    assert!(cmd.contains("charges_with_fee"), "{cmd}");
    // never `--exact`: it needs full module paths and would select nothing
    assert!(!cmd.contains("--exact"), "{cmd}");
    drop(dir);
}

// A test is run, never traced: editing one reruns it - the edited helper beside it reruns it too - and
// triggers no other test and leaves no gap. A dotfile is not part of the change - though a credential
// added to one is still a secret the branch adds.
#[test]
fn a_changed_test_reruns_itself_alone_and_dotfiles_are_no_change() {
    let (dir, _) = map(
        "testedit",
        &[
            ("src/money.rs", "pub fn charge(c: u64) -> u64 { c + 1 }\n"),
            // a `mod tests` split out of `money.rs`: a helper and the test using it
            (
                "src/money/tests.rs",
                "fn sample() -> u64 { 1 }\n#[test]\nfn charges() { assert_eq!(money::charge(sample()), 2); }\n",
            ),
            (".env", "MODE=dev\n"),
        ],
    );
    let d = dir.path();
    run_git(d, &["init", "-q", "-b", "main"]);
    run_git(d, &["add", "-A"]);
    run_git(d, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false",
                 "commit", "-qm", "base"]);
    run_git(d, &["checkout", "-q", "-b", "work"]);
    // only the test file changes - and a tracked dotfile, and an untracked one
    std::fs::write(
        d.join("src/money/tests.rs"),
        "fn sample() -> u64 { 2 }\n#[test]\nfn charges() { assert_eq!(money::charge(sample()), 3); }\n",
    )
    .unwrap();
    // put together rather than written out, so this file never reads as carrying a token
    let token = format!("ghp_{}", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5");
    std::fs::write(d.join(".env"), format!("MODE=prod\nGITHUB_TOKEN={token}\n")).unwrap();
    std::fs::create_dir_all(d.join(".cache")).unwrap();
    std::fs::write(d.join(".cache/state.json"), "{}\n").unwrap();

    let files = scan::collect_files(d).unwrap();
    let caches = scan::build_caches(d, &files);
    let v = insights(&caches, d, "demo", "ts", None);
    let changes = &v["changes"];

    let paths: Vec<&str> =
        changes["changed_files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["src/money/tests.rs"], "no dotfile is part of the change");
    // the secrets scan is the one exception: `.env` is where a credential gets added
    let secret_files: Vec<&str> =
        changes["secrets"]["findings"].as_array().unwrap().iter().map(|f| f["file"].as_str().unwrap()).collect();
    assert_eq!(secret_files, [".env"], "a credential added to a dotfile is still reported");
    let mut rest = v.clone();
    rest["changes"]["secrets"] = json!(null);
    let rest = rest.to_string();
    assert!(!rest.contains("\".env\"") && !rest.contains(".cache/state.json"), "nor named anywhere else in the report");

    let fns = changes["changed_functions"].as_array().unwrap();
    assert!(!fns.is_empty(), "the edited test is a change");
    for f in fns {
        assert_eq!(f["tested"], true, "test code is never untested: {f}");
        assert!(f["tested_by"].as_array().map_or(true, Vec::is_empty), "nothing covers a test: {f}");
    }
    assert_eq!(changes["untested"], json!([]));

    let t = &v["test_triggers"];
    let run = t["run"].as_array().unwrap();
    assert_eq!(run.len(), 1, "an edited test triggers no other test: {run:?}");
    assert_eq!((&run[0]["test"], &run[0]["changed"], &run[0]["helpers"]), (&json!("charges"), &json!(true), &json!(["sample"])));
    assert_eq!(t["add"], json!([]), "and is no coverage gap");
    assert_eq!(t["complete"], true, "every change is traced: {}", t["unmapped"]);
    drop(dir);
}

// Every gap cites a `test_targets` row rather than copying the recommendation, so the citation has
// to resolve - even for trivial functions `test_targets` would otherwise drop as noise.
#[test]
fn gaps_cite_a_target_row_that_survives_truncation() {
    let (dir, _) = map(
        "gapcite",
        &[
            ("src/lib.rs", "pub fn seed() -> u64 { 1 }\n"),
            ("tests/x_test.rs", "#[test]\nfn nothing_useful() { assert!(true); }\n"),
        ],
    );
    let d = dir.path();
    run_git(d, &["init", "-q", "-b", "main"]);
    run_git(d, &["add", "-A"]);
    run_git(d, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false",
                 "commit", "-qm", "base"]);
    run_git(d, &["checkout", "-q", "-b", "work"]);
    // a one-line leaf nobody calls: exactly the shape `test_targets` skips
    std::fs::write(d.join("src/lib.rs"), "pub fn seed() -> u64 { 2 }\n").unwrap();
    // and an edited test, which is a change but never a coverage gap
    std::fs::write(
        d.join("tests/x_test.rs"),
        "#[test]\nfn nothing_useful() { assert!(1 == 1); }\n",
    )
    .unwrap();

    let files = scan::collect_files(d).unwrap();
    let caches = scan::build_caches(d, &files);
    let v = insights(&caches, d, "demo", "ts", None);

    let ids: BTreeSet<&str> = v["test_targets"]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    let add = v["test_triggers"]["add"].as_array().unwrap();
    assert!(!add.is_empty(), "the changed function has no test: {add:?}");
    for a in add {
        let id = a["target"].as_str().unwrap();
        assert_eq!(a["resolved"], true, "{id} is cited but unresolved");
        assert!(ids.contains(id), "{id} missing from test_targets: {ids:?}");
        // a citation, not a second copy
        assert!(a["suggest"].is_null() && a["why"].is_null(), "{a}");
        // nothing covers a test, so recommending one is unactionable advice
        assert!(!id.contains("nothing_useful"), "a changed test is not a gap");
    }
    drop(dir);
}

// Outside a git repo the tab must explain itself rather than look empty.
#[test]
fn test_triggers_say_why_when_git_cannot_answer() {
    let (dir, caches) = map("nogit", &[("src/a.rs", "pub fn one() -> u64 { 1 }\n")]);
    let v = insights(&caches, dir.path(), "demo", "ts", None);
    // both the change set and the triggers that depend on it explain why
    for key in ["changes", "test_triggers"] {
        let t = &v[key];
        assert_eq!(t["available"], false, "{key}");
        assert!(!t["reason"].as_str().unwrap().is_empty(), "{key}");
        assert!(t["hint"].as_str().unwrap().contains("fetch-depth"), "{key}");
    }
    drop(dir);
}

// A python suite reaches a go function over http, which no call in the
// source shows. A recorded run does, and its fixtures are chosen both ways.
#[test]
fn a_recorded_run_selects_the_fixtures_that_executed_the_change() {
    let (dir, _) = map(
        "observed",
        &[
            ("svc/fee.go", "package svc\nfunc Fee() int { return 30 }\nfunc Spare() int { return 1 }\n"),
            ("tests/test_api.py", "def test_refund(client):\n    assert client.post('/refund').ok\n\ndef test_soak(client):\n    assert client.get('/').ok\n"),
        ],
    );
    let d = dir.path();
    std::fs::create_dir_all(d.join(".ccc/observed")).unwrap();
    let record = |name: &str, kind: &str, ms: u64, calls: u64| {
        format!(r#"{{"schema":"ccc-observed/1","fixture":{{"name":"{name}","kind":"{kind}","file":"tests/test_api.py","language":"python"}},"run":"nightly-7","duration_ms":{ms},"files":[{{"path":"svc/fee.go","functions":[{{"name":"Fee","calls":{calls}}}]}}]}}"#)
    };
    std::fs::write(
        d.join(".ccc/observed/nightly.jsonl"),
        [record("test_refund", "integration", 2_000, 2), record("test_soak", "smoke", 90_000, 400)].join("\n"),
    )
    .unwrap();
    run_git(d, &["init", "-q", "-b", "main"]);
    run_git(d, &["add", "-A"]);
    run_git(d, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false",
                 "commit", "-qm", "base"]);
    run_git(d, &["checkout", "-q", "-b", "work"]);
    std::fs::write(d.join("svc/fee.go"), "package svc\nfunc Fee() int { return 45 }\nfunc Spare() int { return 1 }\n").unwrap();

    let files = scan::collect_files(d).unwrap();
    let caches = scan::build_caches(d, &files);
    let v = insights(&caches, d, "demo", "ts", None);
    let o = &v["test_triggers"]["observed"];
    assert_eq!(o["records"], 2, "{o}");
    assert_eq!(o["observed_functions"], 1, "{o}");

    let picked = |mode: &str| -> Vec<&str> {
        o[mode]["fixtures"].as_array().unwrap().iter().map(|f| f["fixture"].as_str().unwrap()).collect()
    };
    assert_eq!(picked("safe"), vec!["test_refund", "test_soak"]);
    // the integration run covers `Fee` for a fraction of the smoke run's cost
    assert_eq!(picked("minimal"), vec!["test_refund"]);
    assert_eq!(o["minimal"]["exact"], true);
    let cmd = o["minimal"]["commands"][0]["command"].as_str().unwrap();
    // the node id, not `-k`: a substring filter would take every test whose name holds this one
    assert_eq!(cmd, "pytest tests/test_api.py::test_refund");
    // and the static run list carries what the record saw, so the two cannot disagree
    let run: Vec<(&str, &str)> = v["test_triggers"]["run"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["test"].as_str().unwrap(), r["evidence"].as_str().unwrap()))
        .collect();
    assert_eq!(run, [("test_refund", "observed"), ("test_soak", "observed")]);
    // each fixture says how many times it ran the changed function
    let soak = &o["safe"]["fixtures"][1];
    assert_eq!(soak["ran"], json!([{"function": "Fee", "file": "svc/fee.go", "calls": 400}]), "{soak}");

    // the change report names the fixtures as what tests `Fee`, strongest evidence first
    let fee = v["changes"]["changed_functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["function"] == "Fee")
        .unwrap();
    assert_eq!(fee["tested"], true);
    assert_eq!(fee["tested_by_sites"][0]["evidence"], "observed");
    assert_eq!(fee["tested_by_sites"][0]["test"], "test_refund");
    assert_eq!(fee["tested_by_sites"][0]["calls"], 2);
    // and no gap is reported for a function a run saw executed
    assert!(v["test_triggers"]["add"].as_array().unwrap().is_empty(), "{}", v["test_triggers"]["add"]);
    drop(dir);
}

// A record of a test the map holds is that test, however it wrote the path and whether it named the language:
// one row, one command. A test this repository does not hold still counts, and has no command here.
#[test]
fn a_recorded_test_is_the_one_the_source_shows_and_one_held_elsewhere_has_no_command() {
    let (dir, _) = map(
        "observed-held",
        &[
            ("pyproject.toml", "[tool.pytest.ini_options]\n"),
            ("billing.py", "def charge(n):\n    return n + 1\n"),
            ("tests/test_billing.py", "from billing import charge\n\n\ndef test_charge():\n    assert charge(1) == 2\n"),
        ],
    );
    let d = dir.path();
    std::fs::create_dir_all(d.join(".ccc/observed")).unwrap();
    let record = |fixture: &str| {
        format!(r#"{{"schema":"ccc-observed/1","fixture":{fixture},"files":[{{"path":"billing.py","functions":[{{"name":"charge"}}]}}]}}"#)
    };
    let records = [
        // a CI checkout's absolute path, and no language
        record(r#"{"name":"test_charge","kind":"unit","file":"/builds/acme/svc/tests/test_billing.py"}"#),
        // another repository's test, and one recorded without its file
        record(r#"{"name":"test_refund","kind":"contract","file":"payments/tests/test_refund.py","language":"python"}"#),
        record(r#"{"name":"test_smoke","kind":"smoke","language":"python"}"#),
    ];
    std::fs::write(d.join(".ccc/observed/run.jsonl"), records.join("\n")).unwrap();
    base_and_branch(d);
    std::fs::write(d.join("billing.py"), "def charge(n):\n    return n + 2\n").unwrap();

    let v = insights_of(d);
    let t = &v["test_triggers"];
    let run: Vec<(&str, &str, &str)> = t["run"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["test"].as_str().unwrap(), r["file"].as_str().unwrap(), r["evidence"].as_str().unwrap()))
        .collect();
    // the record and the import are one test, the stronger evidence leading
    assert_eq!(
        run,
        [
            ("test_smoke", "", "observed"),
            ("test_refund", "payments/tests/test_refund.py", "observed"),
            ("test_charge", "tests/test_billing.py", "observed"),
        ]
    );
    for commands in [&t["commands"], &t["observed"]["safe"]["commands"]] {
        let commands = commands.as_array().unwrap();
        assert_eq!(commands.len(), 3, "{commands:?}");
        assert_eq!(commands[0]["command"], "pytest tests/test_billing.py::test_charge");
        assert_eq!((&commands[1]["command"], &commands[2]["command"]), (&Value::Null, &Value::Null));
        assert!(commands[1]["reason"].as_str().unwrap().contains("without its file"), "{}", commands[1]);
        assert!(commands[2]["reason"].as_str().unwrap().contains("payments/tests/test_refund.py"), "{}", commands[2]);
    }
    // and the change report names it once
    let charge = v["changes"]["changed_functions"].as_array().unwrap().iter().find(|f| f["function"] == "charge").unwrap();
    assert_eq!(charge["tested_by"], json!(["test_smoke", "test_refund", "test_charge"]), "{charge}");
    drop(dir);
}

// `main` holds what is on disk, and `work` branches off it
fn base_and_branch(d: &std::path::Path) {
    run_git(d, &["init", "-q", "-b", "main"]);
    run_git(d, &["add", "-A"]);
    run_git(d, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "base"]);
    run_git(d, &["checkout", "-q", "-b", "work"]);
}

// the payload for the tree as it stands now
fn insights_of(d: &std::path::Path) -> Value {
    let files = scan::collect_files(d).unwrap();
    let caches = scan::build_caches(d, &files);
    insights(&caches, d, "demo", "ts", None)
}

// A helper is no test: editing one reruns exactly the tests that call it, by their node ids
#[test]
fn a_changed_helper_reruns_the_tests_that_call_it_and_no_other() {
    let test_file = |sample: &str| {
        format!(
            "from app.money import charge\n\ndef sample():\n    return {sample}\n\n\
             def test_charges():\n    assert charge(sample()) == 1\n\n\
             def test_other():\n    assert charge(2) == 2\n"
        )
    };
    let (dir, _) = map(
        "helperedit",
        &[("app/money.py", "def charge(cents):\n    return cents\n"), ("tests/test_money.py", &test_file("1"))],
    );
    let d = dir.path();
    base_and_branch(d);
    std::fs::write(d.join("tests/test_money.py"), test_file("1 + 0")).unwrap();

    let t = &insights_of(d)["test_triggers"];
    let run: Vec<(&str, &Value, &Value)> =
        t["run"].as_array().unwrap().iter().map(|r| (r["test"].as_str().unwrap(), &r["changed"], &r["helpers"])).collect();
    assert_eq!(run, [("test_charges", &json!(false), &json!(["sample"]))]);
    assert_eq!(t["commands"][0]["command"], "pytest tests/test_money.py::test_charges");
    assert_eq!(t["complete"], true, "{}", t["unmapped"]);
    drop(dir);
}

// A test registered by title is no definition, so an edit inside one lands in none - but it is still an
// edit to that test, and reruns it. An edit outside every test, and a file the map does not read, are
// changes no test is tied to: the list says it is incomplete rather than look whole.
#[test]
fn an_edit_inside_a_registered_test_reruns_it_and_one_outside_any_is_unmapped() {
    let suite = |top: &str, refund: &str| {
        format!(
            "import {{ charge }} from \"../app/money\";\n{top}\n\
             describe(\"billing\", () => {{\n  it(\"charges\", () => {{\n    expect(charge(1)).toBe(1);\n  }});\n\
             \x20 it(\"refunds\", () => {{\n    expect(charge({refund})).toBe({refund});\n  }});\n}});\n"
        )
    };
    let (dir, _) = map(
        "labeledit",
        &[
            ("app/money.ts", "export function charge(n: number): number {\n  return n;\n}\n"),
            ("tests/money.test.ts", &suite("", "-1")),
        ],
    );
    let d = dir.path();
    base_and_branch(d);
    // a line inside `refunds`, nothing else
    std::fs::write(d.join("tests/money.test.ts"), suite("", "-2")).unwrap();
    let v = insights_of(d);
    let t = &v["test_triggers"];
    let run: Vec<(&str, &Value)> =
        t["run"].as_array().unwrap().iter().map(|r| (r["test"].as_str().unwrap(), &r["changed"])).collect();
    assert_eq!(run, [("it(\"refunds\")", &json!(true))]);
    assert_eq!((&t["complete"], &t["unmapped"]), (&json!(true), &json!([])));
    // nothing names the runner here, so no command - and the reason, rather than a guess at jest
    assert_eq!(t["commands"][0]["command"], Value::Null);
    assert!(t["commands"][0]["reason"].as_str().unwrap().contains("package.json"), "{}", t["commands"]);

    // a statement at the file's top level, and a file in no language the map reads
    std::fs::write(d.join("tests/money.test.ts"), suite("console.log(\"loaded\");", "-2")).unwrap();
    std::fs::write(d.join("NOTES.txt"), "run the slow suite too\n").unwrap();
    let v = insights_of(d);
    let t = &v["test_triggers"];
    let unmapped: Vec<(&str, &str)> = t["unmapped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| (u["kind"].as_str().unwrap(), u["file"].as_str().unwrap()))
        .collect();
    assert_eq!(unmapped, [("module_code", "tests/money.test.ts"), ("file", "NOTES.txt")]);
    assert_eq!(t["complete"], false);
    assert_eq!(t["run"][0]["test"], "it(\"refunds\")", "what is traced still runs");
    drop(dir);
}

// `#[cfg]` variants share a name, and nothing in the source says which one a call reaches: a test calling
// through one is a test that *may* run the edited variant - listed as such, never run as if it did
#[test]
fn a_call_that_may_reach_either_definition_is_uncertain_and_not_run() {
    let sep = |unix: &str| {
        format!(
            "#[cfg(unix)]\npub fn sep() -> char {{ '{unix}' }}\n#[cfg(windows)]\npub fn sep() -> char {{ '\\\\' }}\n\
             pub fn join(a: &str) -> String {{ let mut s = a.to_string(); s.push(sep()); s }}\n"
        )
    };
    let (dir, _) = map(
        "cfgmaybe",
        &[
            ("src/sep.rs", &sep("/")),
            ("tests/sep_test.rs", "#[test]\nfn joins() { assert!(!sep::join(\"a\").is_empty()); }\n"),
        ],
    );
    let d = dir.path();
    base_and_branch(d);
    std::fs::write(d.join("src/sep.rs"), sep("|")).unwrap();

    let v = insights_of(d);
    let t = &v["test_triggers"];
    assert_eq!(t["run"], json!([]), "nothing says `join` reaches the edited `sep`");
    assert_eq!(t["complete"], false, "a test the run list leaves out may reach the change");
    let maybe: Vec<&str> = t["uncertain"].as_array().unwrap().iter().map(|m| m["test"].as_str().unwrap()).collect();
    assert_eq!(maybe, ["joins"]);
    // the change report says the same of it
    let changed = v["changes"]["changed_functions"].as_array().unwrap();
    let edited = changed.iter().find(|f| f["function"] == "sep").unwrap();
    assert_eq!((&edited["coverage"], &edited["tested"]), (&json!("uncertain"), &json!(false)), "{edited}");
    assert_eq!(edited["maybe_tested_by"][0]["test"], "joins");
    assert_eq!(v["changes"]["untested"], json!([]), "a test may reach it, so it is no gap either");
    drop(dir);
}

// Without records the payload is exactly what it was before they existed.
#[test]
fn no_records_means_no_observed_section() {
    let (dir, _) = map("unobserved", &[("src/a.rs", "pub fn one() -> u64 { 1 }\n")]);
    let d = dir.path();
    run_git(d, &["init", "-q", "-b", "main"]);
    run_git(d, &["add", "-A"]);
    run_git(d, &["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false",
                 "commit", "-qm", "base"]);
    let files = scan::collect_files(d).unwrap();
    let caches = scan::build_caches(d, &files);
    let v = insights(&caches, d, "demo", "ts", None);
    assert_eq!(v["test_triggers"]["available"], true);
    assert!(v["test_triggers"].get("observed").is_none());
    drop(dir);
}

#[test]
fn payload_is_shaped_and_services_fall_back_to_directories() {
    let (dir, caches) = map("payload", &[
        ("api/main.go", "package main\nfunc handle() int { return 1 }\n"),
        ("lib/money.go", "package money\nfunc Charge() int { return 2 }\n"),
    ]);
    let v = insights(&caches, dir.path(), "demo", "ts", None);
    assert_eq!(v["schema"], SCHEMA);
    assert_eq!(v["totals"]["files"], 2);
    assert_eq!(v["services"]["source"], "top-level directories (no .ccc/map.json)");
    let names: Vec<&str> = v["services"]["services"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["api", "lib"]);
    // every tab the UI renders must be present
    for key in ["flame", "hot", "services", "lints", "languages", "test_targets"] {
        assert!(!v[key].is_null(), "missing {key}");
    }
    assert!(!v["flame"]["groups"].as_array().unwrap().is_empty());
    assert!(!v["lints"]["rules"].as_array().unwrap().is_empty());
    drop(dir);
}
