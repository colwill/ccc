use super::*;
use super::edges::{detect_edges, impact_closure, merge_rpc_edges};
use super::manifests::manifest_identity;
use super::resolve::{Indexes, OwnedCall, Through, TypeRef};
use crate::contracts::ContractIndex;
use crate::paths::names_project;
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

mod exclude;
mod minimal;
mod removals;
mod story;

#[test]
fn bare_patterns_are_directory_prefixes() {
    let mut services = BTreeMap::new();
    services.insert("auth".to_string(), vec!["apps/auth".to_string()]);
    services.insert("all-go".to_string(), vec!["**/*.go".to_string()]);
    let m = build_matchers(&services).unwrap();
    assert_eq!(assign(&m, "apps/auth/src/login.rs"), vec!["auth"]);
    assert_eq!(assign(&m, "apps/billing/pay.go"), vec!["all-go"]);
    assert!(assign(&m, "apps/authx/no.rs").is_empty());
}

fn svc_map(pairs: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
    pairs
        .iter()
        .map(|(n, s)| ((*n).into(), s.iter().map(|x| x.to_string()).collect()))
        .collect()
}

// every definition here is a free rust function
fn test_idx(def_services: BTreeMap<String, BTreeSet<String>>, calls: Vec<OwnedCall>) -> Indexes {
    let defs: BTreeMap<(&'static str, String), BTreeSet<String>> =
        def_services.into_iter().map(|(name, svcs)| (("rust", name), svcs)).collect();
    Indexes {
        def_services: defs.clone(),
        free_services: defs,
        method_services: BTreeMap::new(),
        method_defs: BTreeMap::new(),
        type_services: BTreeMap::new(),
        module_services: BTreeMap::new(),
        project_services: BTreeMap::new(),
        imports: BTreeMap::new(),
        exact_imports: BTreeMap::new(),
        wildcard_imports: BTreeMap::new(),
        external: BTreeMap::new(),
        calls,
        type_refs: Vec::new(),
    }
}

// a rust call as the extractor reads it: a bare name, or a path ending at the module it names
fn call(svc: &str, name: &str, q: Option<&str>, typed: bool) -> OwnedCall {
    let through = match (typed, q) {
        (false, _) => Through::Loose,
        (true, None) => Through::Here,
        (true, Some(q)) => Through::Module(q.rsplit("::").next().unwrap_or(q).to_string()),
    };
    OwnedCall {
        service: svc.into(),
        file: format!("{svc}/main.rs"),
        line: 1,
        name: name.into(),
        qualifier: q.map(|s| s.into()),
        recv_type: None,
        typed,
        family: "rust",
        through,
        nameable: None,
    }
}

// In a typed language a bare name is never evidence. The old one-other-definer rule attributed
// stdlib method names (`.ok()`, `.parse()`) to project functions that happened to share them.
#[test]
fn typed_calls_need_evidence_not_just_a_matching_name() {
    let defs = svc_map(&[
        ("charge", &["billing"]),
        ("new", &["billing", "auth"]),
        ("verify", &["auth", "billing"]),
        ("run", &["billing", "gateway"]),
    ]);
    let idx = test_idx(
        defs,
        vec![
            call("gateway", "charge", None, true),        // sole definer, no evidence
            call("gateway", "new", None, true),           // ambiguous
            call("gateway", "verify", Some("crate::auth"), true), // qualified
            call("billing", "charge", None, true),        // its own symbol
            call("gateway", "run", None, true),           // its own too, whoever else has one
        ],
    );
    let (edges, callers, unresolved) = detect_edges(&idx, &BTreeMap::new());
    let pairs: Vec<(&str, &str)> = edges.iter().map(|e| (e.from.as_str(), e.to.as_str())).collect();
    // only the qualified call survives
    assert_eq!(pairs, vec![("gateway", "auth")]);
    assert_eq!(edges[0].symbols[0].via, "qualifier");
    assert!(!callers.contains_key("charge"), "no evidence, so no caller");

    // and the ones that were dropped are reported, not silently lost
    let reasons: Vec<(&str, &str)> = unresolved
        .iter()
        .map(|u| (u.symbol.as_str(), u.reason.as_str()))
        .collect();
    assert_eq!(reasons, vec![("charge", "no-evidence"), ("new", "ambiguous")]);
}

// untyped languages have nothing better, so they keep the old fallback -
// flagged `name-only` so a reader can tell it apart from real evidence
#[test]
fn untyped_calls_keep_the_single_definer_fallback() {
    let idx = test_idx(
        svc_map(&[("charge", &["billing"])]),
        vec![call("gateway", "charge", None, false)],
    );
    let (edges, _, unresolved) = detect_edges(&idx, &BTreeMap::new());
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].symbols[0].via, "name-only");
    assert!(unresolved.is_empty());
}

// the strongest route: the receiver's declared type addresses the method
#[test]
fn receiver_type_resolves_a_method_call() {
    let mut idx = test_idx(
        svc_map(&[("charge", &["billing", "auth"])]),
        vec![OwnedCall {
            service: "gateway".into(),
            file: "gateway/main.rs".into(),
            line: 3,
            name: "charge".into(),
            qualifier: Some("client".into()),
            recv_type: Some("Ledger".into()),
            typed: true,
            family: "rust",
            through: Through::Value,
            nameable: None,
        }],
    );
    // `Ledger::charge` exists only in billing, so the ambiguity of the bare
    // name `charge` does not matter
    idx.method_services.insert(
        ("rust", "Ledger".into(), "charge".into()),
        ["billing".to_string()].into(),
    );
    let (edges, _, unresolved) = detect_edges(&idx, &BTreeMap::new());
    assert_eq!(edges.len(), 1);
    assert_eq!((edges[0].from.as_str(), edges[0].to.as_str()), ("gateway", "billing"));
    assert_eq!(edges[0].symbols[0].via, "receiver-type");
    assert!(unresolved.is_empty());
}

// Naming another service's type in a signature is a dependency, even with no call between them - where the
// file brings that type in from there. A type the referring service defines itself (`Caller`), one imported
// from outside the project (tree-sitter's `Node`), and one no import brings in (`Ledger`) are not.
#[test]
fn type_references_in_signatures_are_edges() {
    let mut idx = test_idx(BTreeMap::new(), Vec::new());
    for (ty, svcs) in [
        ("Invoice", vec!["billing"]),
        ("Caller", vec!["billing", "gateway"]),
        ("Node", vec!["billing"]),
        ("Ledger", vec!["billing"]),
    ] {
        idx.type_services.insert(("rust", ty.to_string()), svcs.iter().map(|s| s.to_string()).collect());
    }
    idx.imports.insert(
        "gateway/main.rs".into(),
        [("Invoice".to_string(), ["billing".to_string()].into())].into(),
    );
    idx.external.insert("gateway/main.rs".into(), ["Node".to_string()].into());
    for (line, ty) in [(7, "Invoice"), (8, "Caller"), (9, "Node"), (10, "Ledger")] {
        idx.type_refs.push(TypeRef {
            service: "gateway".into(),
            file: "gateway/main.rs".into(),
            line,
            type_name: ty.into(),
            family: "rust",
            nameable: None,
        });
    }
    let (edges, _, _) = detect_edges(&idx, &BTreeMap::new());
    assert_eq!(edges.len(), 1);
    let named: Vec<&str> = edges[0].symbols.iter().map(|s| s.symbol.as_str()).collect();
    assert_eq!(named, ["Invoice"], "only the type the file imports from billing");
    assert_eq!(edges[0].symbols[0].kind, "type");
    assert_eq!(edges[0].symbols[0].via, "type-reference");
}

// A typed call reaches what its type or its path names. A method of a value whose type is not known
// (`parse_removals(diff).into_iter().collect()`) is reported with what it may have been and never made an edge,
// whatever the value's words read (`r.changes.iter().map()`); a path from outside the project
// (`std::process::Command::new`) is no call into it; and a method of a type the caller's own service defines
// stays home, whoever else defines one of the name.
#[test]
fn typed_calls_go_by_type_and_path_never_by_name() {
    let mut idx = test_idx(svc_map(&[("map", &["changes"]), ("new", &["edit"])]), Vec::new());
    idx.method_defs.insert(("rust", "collect".into()), ["insights".to_string()].into());
    idx.method_services.insert(
        ("rust", "Caller".into(), "name".into()),
        ["coverage".to_string(), "server".to_string()].into(),
    );
    let on = |name: &str, q: &str, recv: Option<&str>, through: Through| OwnedCall {
        service: "server".into(),
        file: "server/main.rs".into(),
        line: 1,
        name: name.into(),
        qualifier: Some(q.into()),
        recv_type: recv.map(String::from),
        typed: true,
        family: "rust",
        through,
        nameable: None,
    };
    idx.calls = vec![
        on("collect", "parse_removals(diff).into_iter()", None, Through::Value),
        on("map", "r.changes.iter()", None, Through::Value),
        on("new", "std::process::Command", None, Through::Outside),
        on("name", "caller", Some("Caller"), Through::Value),
    ];
    let (edges, callers, unresolved) = detect_edges(&idx, &BTreeMap::new());
    assert!(edges.is_empty(), "{:?}", edges.iter().map(|e| (&e.from, &e.to)).collect::<Vec<_>>());
    assert!(callers.is_empty());
    let reported: Vec<(&str, &str, Vec<&str>)> = unresolved
        .iter()
        .map(|u| (u.symbol.as_str(), u.reason.as_str(), u.candidates.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(reported, [("collect", "no-evidence", vec!["insights"])]);
}

// A typed path is read from its root: `billing::charge()` reaches billing's free `charge`, a path starting at
// a project's crate names that crate outright, and a module the caller's own service has is the one an
// unimported path means - however many services keep a module of the name.
#[test]
fn a_typed_path_reaches_the_module_it_ends_at() {
    let mut idx = test_idx(svc_map(&[("charge", &["billing", "ledger"]), ("parse", &["changes", "map"])]), Vec::new());
    idx.module_services.insert(("rust", "billing".into()), ["billing".to_string()].into());
    idx.module_services.insert(("rust", "resolve".into()), ["changes".to_string(), "map".to_string()].into());
    idx.project_services.insert("acme-ledger".into(), ["ledger".to_string()].into());
    let mut via_module = call("gateway", "charge", Some("billing"), true);
    via_module.through = Through::Module("billing".into());
    let mut via_crate = call("gateway", "charge", Some("acme_ledger::fees"), true);
    via_crate.through = Through::Module("fees".into());
    let mut own_module = call("changes", "parse", Some("resolve"), true);
    own_module.through = Through::Module("resolve".into());
    idx.calls = vec![via_module, via_crate, own_module];
    let (edges, _, unresolved) = detect_edges(&idx, &BTreeMap::new());
    let found: Vec<(&str, &str, &str)> =
        edges.iter().flat_map(|e| e.symbols.iter().map(move |s| (e.from.as_str(), e.to.as_str(), s.via.as_str()))).collect();
    assert_eq!(found, [("gateway", "billing", "qualifier"), ("gateway", "ledger", "project")]);
    assert!(unresolved.is_empty(), "{unresolved:?}");
}

// What a crate is built against, read from its manifest the way cargo writes it: every table and form a dependency
// takes, each by the name its code calls it - and nothing a workspace only sets versions for.
#[test]
fn a_manifests_dependencies_are_read_every_way_cargo_writes_them() {
    let toml = r#"[package]
name = "ccc-server"

[workspace.dependencies]
not-a-dep = "1"

[dependencies]
ccc-core.workspace = true
serde = { version = "1", features = ["derive"] }
helpers = { path = "../package/helpers", package = "acme-helpers" } # renamed
"quoted-name" = "2"
other.package = "acme-other"
other.path = "../other"

[dependencies.tables]
version = "1"
features = [
    "a",
    "b",
]

[target.'cfg(unix)'.dependencies]
nix = "0.27"

[target."x86_64-pc-windows-msvc".dependencies.winapi]
version = "0.3"

[dev-dependencies]
ccc-edit.workspace = true

[build-dependencies]
cc = "1"

[features]
default = []
"#;
    let deps = cargo_deps(toml);
    let names = |s: &BTreeSet<String>| s.iter().map(String::as_str).collect::<Vec<_>>().join(" ");
    assert_eq!(names(&deps.normal), "acme_helpers acme_other ccc_core nix quoted_name serde tables winapi");
    assert_eq!(names(&deps.dev), "ccc_edit");
    assert_eq!(names(&deps.build), "cc");
}

// A call or a type is never drawn into a service it could not be built against or name a definition in - its
// crate does not depend on that one's, or the one definition there is private: reported `unreachable`,
// whatever the evidence. The same call where the service is reachable is an edge.
#[test]
fn a_service_the_caller_cannot_reach_is_reported_not_drawn() {
    let mut idx = test_idx(svc_map(&[("charge", &["billing"])]), Vec::new());
    idx.module_services.insert(("rust", "billing".into()), ["billing".to_string()].into());
    let through = |svc: &str, open: &[&str]| {
        let mut c = call(svc, "charge", Some("billing"), true);
        c.through = Through::Module("billing".into());
        c.nameable = Some(open.iter().map(|s| s.to_string()).collect());
        c
    };
    idx.calls = vec![through("gateway", &[]), through("auth", &["billing"])];
    idx.type_services.insert(("rust", "Invoice".into()), ["billing".to_string()].into());
    idx.imports.insert(
        "gateway/main.rs".into(),
        [("Invoice".to_string(), ["billing".to_string()].into())].into(),
    );
    idx.type_refs.push(TypeRef {
        service: "gateway".into(),
        file: "gateway/main.rs".into(),
        line: 2,
        type_name: "Invoice".into(),
        family: "rust",
        nameable: Some(BTreeSet::new()),
    });
    let (edges, _, unresolved) = detect_edges(&idx, &BTreeMap::new());
    let pairs: Vec<(&str, &str)> = edges.iter().map(|e| (e.from.as_str(), e.to.as_str())).collect();
    assert_eq!(pairs, [("auth", "billing")]);
    let reported: Vec<(&str, &str, &str, Vec<&str>)> = unresolved
        .iter()
        .map(|u| (u.from.as_str(), u.symbol.as_str(), u.reason.as_str(), u.candidates.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(reported, [("gateway", "charge", "unreachable", vec!["billing"])]);
}

// The regression guard, on this repository: a rust call crosses into another service only where its crate
// depends on that service's crate - cargo builds nothing else. Before calls in typed languages went by type and
// path, 96 of the 172 service edges drawn here had no dependency behind them.
#[test]
fn rust_service_edges_follow_the_cargo_dependencies() {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let Ok(map) = fs::read_to_string(root.join(".ccc/map.json")) else { return };
    let map: serde_json::Value = serde_json::from_str(&map).unwrap();
    let services: BTreeMap<String, Vec<String>> = serde_json::from_value(map["services"].clone()).unwrap();
    let relatives: BTreeMap<String, Vec<String>> =
        serde_json::from_value(map["relatives"].clone()).unwrap_or_default();
    let matchers = build_matchers(&services).unwrap();

    // each rust service's manifest: its package name, and the crates it depends on, dev and build included
    let manifest = |dir: &str| fs::read_to_string(root.join(dir).join("Cargo.toml")).ok();
    let mut crate_of: BTreeMap<String, String> = BTreeMap::new();
    let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (svc, dirs) in &services {
        let text = dirs
            .iter()
            .find_map(|d| manifest(d))
            .or_else(|| dirs.iter().any(|d| d == "src").then(|| manifest("")).flatten());
        let Some(text) = text else { continue };
        deps.entry(svc.clone()).or_default();
        let mut section = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line;
                continue;
            }
            let key = line.split(['.', '=', ' ']).next().unwrap_or("");
            if section == "[package]" && key == "name" {
                let name = line.split_once('=').map_or("", |(_, v)| v.trim().trim_matches('"'));
                crate_of.insert(name.to_string(), svc.clone());
            }
            if matches!(section, "[dependencies]" | "[dev-dependencies]" | "[build-dependencies]") && !key.is_empty() {
                deps.entry(svc.clone()).or_default().insert(key.to_string());
            }
        }
    }
    let direct: BTreeMap<&String, BTreeSet<&String>> =
        deps.iter().map(|(s, ds)| (s, ds.iter().filter_map(|d| crate_of.get(d)).collect())).collect();
    let closure = |from: &String| -> BTreeSet<&String> {
        let mut seen = BTreeSet::new();
        let mut todo: Vec<&String> = direct.get(from).into_iter().flatten().copied().collect();
        while let Some(s) = todo.pop() {
            if seen.insert(s) {
                todo.extend(direct.get(s).into_iter().flatten().copied());
            }
        }
        seen
    };

    let files = crate::scan::collect_files(root).unwrap();
    let caches = crate::scan::build_caches(root, &files);
    let projects = super::manifests::manifest_identities(root);
    let reach = crate::coverage::Reach::of(&caches, &projects);
    let idx = super::resolve::build_indexes(root, &caches, &matchers, &reach);
    let (edges, _, _) = detect_edges(&idx, &BTreeMap::new());
    let mut impossible = Vec::new();
    for e in edges.iter().filter(|e| deps.contains_key(&e.from)) {
        let allowed = closure(&e.from).contains(&e.to) || relatives.get(&e.from).is_some_and(|r| r.contains(&e.to));
        if allowed {
            continue;
        }
        for s in e.symbols.iter().filter(|s| s.file.ends_with(".rs")) {
            impossible.push(format!("{} -> {}: {} at {}:{} ({}, {})", e.from, e.to, s.symbol, s.file, s.line, s.kind, s.via));
        }
    }
    assert!(
        impossible.is_empty(),
        "{} rust reference(s) cross into a service their crate does not depend on:\n{}",
        impossible.len(),
        impossible.join("\n")
    );
}

fn fixture(lang: crate::languages::Language, rel: &str, src: &str) -> FileCache {
    let ex = crate::extract::extract(lang, src).expect("parse");
    FileCache {
        rel_path: PathBuf::from(rel),
        cache_name: rel.replace('/', "-"),
        display_name: rel.to_string(),
        language: lang,
        lines: src.lines().count(),
        consts: ex.consts,
        funcs: ex.funcs,
        refs: ex.refs,
        notes: ex.notes,
        calls: ex.calls,
        uses: ex.uses,
        imports: ex.imports,
        types: ex.types,
        modules: ex.modules,
        withdrawn: ex.withdrawn,
        constructs: ex.constructs,
        labels: ex.labels,
        supers: ex.supers,
    }
}

const BILLING_PROTO: &str = "syntax = \"proto3\";\n\
    package acme.billing.v1;\n\
    message CreateInvoiceRequest { string customer = 1; }\n\
    message Invoice { string id = 1; }\n\
    service Billing { rpc CreateInvoice(CreateInvoiceRequest) returns (Invoice); }\n";

// a typescript client and a go server, with the schema in a third service
fn rpc_repo() -> (Vec<FileCache>, Vec<(String, GlobSet)>) {
    use crate::languages::Language;
    let caches = vec![
        fixture(
            Language::TypeScript,
            "gateway/charge.ts",
            "import { BillingClient } from \"../gen/acme/billing/v1/billing_grpc_pb\";\n\
             export function charge() {\n\
             \x20 const client = new BillingClient(\"addr\");\n\
             \x20 client.createInvoice({});\n\
             }\n",
        ),
        fixture(
            Language::Go,
            "billing/server.go",
            "package billing\n\
             import billingv1 \"github.com/acme/gen/acme/billing/v1\"\n\
             type server struct{}\n\
             func (s *server) CreateInvoice(ctx context.Context, req *billingv1.CreateInvoiceRequest) (*billingv1.Invoice, error) {\n\
             \treturn nil, nil\n\
             }\n",
        ),
        fixture(Language::Proto, "shared/billing.proto", BILLING_PROTO),
    ];
    let mut services = BTreeMap::new();
    for s in ["gateway", "billing", "shared"] {
        services.insert(s.to_string(), vec![format!("{s}/**")]);
    }
    (caches, build_matchers(&services).expect("globs"))
}

// no comment at either end: the schema is what joins them
#[test]
fn an_rpc_joins_a_client_to_its_handler_across_languages() {
    let (caches, matchers) = rpc_repo();
    let contracts = ContractIndex::build(&caches, &[]);
    let mut edges = Vec::new();
    let mut callers = BTreeMap::new();
    let mut unresolved = vec![UnresolvedCall {
        symbol: "createInvoice".into(),
        file: "gateway/charge.ts".into(),
        line: 4,
        from: "gateway".into(),
        reason: "no-evidence".into(),
        candidates: Vec::new(),
    }];
    merge_rpc_edges(&mut edges, &mut callers, &mut unresolved, &caches, &matchers, &contracts);

    let found: Vec<(&str, &str, &str)> = edges
        .iter()
        .flat_map(|e| e.symbols.iter().map(move |s| (e.from.as_str(), e.to.as_str(), s.kind.as_str())))
        .collect();
    assert_eq!(
        found,
        vec![
            // the handler depends on the schema it implements
            ("billing", "shared", "type"),
            ("gateway", "billing", "call"),
            ("gateway", "shared", "type"),
        ]
    );
    assert!(edges.iter().flat_map(|e| &e.symbols).all(|s| s.via == "rpc"
        && s.symbol == "acme.billing.v1.Billing/CreateInvoice"));
    // the go handler's report names the typescript service that calls it
    assert_eq!(callers["CreateInvoice"], BTreeSet::from(["gateway".to_string()]));
    // and the call the name-based resolver gave up on is accounted for
    assert!(unresolved.is_empty(), "{unresolved:?}");

    // a changed schema reaches both ends
    let impact = impact_closure(&BTreeSet::from(["shared".to_string()]), &edges);
    let hit: BTreeSet<&str> = impact.iter().map(|i| i.service.as_str()).collect();
    assert_eq!(hit, BTreeSet::from(["shared", "billing", "gateway"]));
}

// unknown keys stay ignored, so an older ccc reads a newer map.json
#[test]
fn unknown_keys_are_ignored() {
    let cfg: ChangesConfig = serde_json::from_str(
        r#"{"services":{"gateway":["gateway/**"]},"relatives":{},"future_field":42}"#,
    )
    .expect("parse");
    assert_eq!(cfg.services.len(), 1);
}

#[test]
fn manifests_identify_projects_for_cross_project_imports() {
    assert_eq!(
        manifest_identity("go.mod", "module github.com/acme/billing\n\ngo 1.22\n").as_deref(),
        Some("github.com/acme/billing")
    );
    assert_eq!(
        manifest_identity("Cargo.toml", "[package]\nname = \"billing-core\"\n").as_deref(),
        Some("billing-core")
    );
    assert_eq!(
        manifest_identity("package.json", r#"{"name":"@acme/billing"}"#).as_deref(),
        Some("@acme/billing")
    );
    // a go import inside the module resolves by path prefix
    assert!(names_project(
        "github.com/acme/billing/pkg/money",
        "github.com/acme/billing"
    ));
    assert!(!names_project("github.com/acme/other/pkg", "github.com/acme/billing"));
    // a hyphenated crate is written underscored in code
    assert!(names_project("billing_core::charge", "billing-core"));
}

#[test]
fn closure_walks_reverse_edges_transitively() {
    let edge = |from: &str, to: &str| ServiceEdge {
        from: from.into(),
        to: to.into(),
        declared: false,
        detected: true,
        symbols: vec![],
    };
    // web -> api -> core; worker -> core; unrelated -> web is upstream only
    let edges = vec![edge("web", "api"), edge("api", "core"), edge("worker", "core")];
    let changed: BTreeSet<String> = ["core".to_string()].into();
    let impact = impact_closure(&changed, &edges);
    let names: Vec<&str> = impact.iter().map(|i| i.service.as_str()).collect();
    assert_eq!(names, vec!["api", "core", "web", "worker"]);
    let web = impact.iter().find(|i| i.service == "web").unwrap();
    assert_eq!(web.reason, "dependency");
    assert_eq!(web.path, vec!["core", "api", "web"]);
}

// A call at a test file's top level runs when the runner collects the file, under no test it can select:
// test code reaches the function, and the report says where, but nothing is known to test it.
#[test]
fn a_top_level_test_call_is_unattributed_not_tested() {
    let base: &[(&str, &str)] = &[
        ("lib/pay.py", "def charge(cents):\n    return cents\n"),
        ("lib/test_smoke.py", "from lib.pay import charge\n\ncharge(1)\n"),
    ];
    let head: &[(&str, &str)] = &[(
        "lib/pay.py",
        "def charge(cents):\n    return cents + 1\n",
    )];
    let report = changes_fixture(base, head, "top-level-test");
    let charge = report
        .changed_functions
        .iter()
        .find(|f| f.function == "charge")
        .expect("charge changed");
    assert_eq!(charge.coverage, Coverage::Unattributed);
    assert!(!charge.tested, "no test a runner selects is seen reaching it");
    assert!(charge.tested_by.is_empty(), "there is no test to name");
    let at: Vec<(&str, usize, Option<&str>)> = charge
        .unattributed
        .iter()
        .map(|u| (u.file.as_str(), u.line, u.helper.as_deref()))
        .collect();
    assert_eq!(at, vec![("lib/test_smoke.py", 3, None)]);
    // not untested either: `--fail-untested` fails only where nothing reaches it
    assert!(report.untested.is_empty());
    assert_eq!((report.counts.unattributed, report.counts.untested), (1, 0));
}

#[test]
fn qualifier_segment_matching() {
    assert!(qualifier_names_service("billing", "billing"));
    assert!(qualifier_names_service("crate::billing", "billing"));
    assert!(qualifier_names_service("self.billing", "billing"));
    assert!(qualifier_names_service("&billing", "billing"));
    assert!(!qualifier_names_service("billingx", "billing"));
    assert!(!qualifier_names_service("self", "billing"));
}

// the map is a person's work: `ccc init` reads it and never writes over it
#[test]
fn init_keeps_an_existing_map() {
    let dir = std::env::temp_dir().join(format!("ccc-init-keeps-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".ccc")).unwrap();
    fs::write(
        dir.join(".ccc").join(CONFIG_NAME),
        r#"{ "services": { "payments": ["payments/**"] } }"#,
    )
    .unwrap();
    let loaded = ChangesConfig::load(&dir).unwrap();
    assert_eq!(loaded.services.keys().collect::<Vec<_>>(), vec!["payments"]);
    assert!(init_config(&dir).is_err());
    let _ = fs::remove_dir_all(&dir);
}

fn run(dir: &Path, cmd: &[&str]) {
    let out = Command::new(cmd[0])
        .args(&cmd[1..])
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("running {cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_all(dir: &Path, msg: &str) {
    run(dir, &["git", "add", "-A"]);
    run(
        dir,
        &[
            "git",
            "-c", "user.name=changes-test",
            "-c", "user.email=changes@test",
            "-c", "commit.gpgsign=false",
            "commit", "-q", "-m", msg,
        ],
    );
}

fn rev_head(dir: &Path) -> String {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_files(dir: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let to = dir.join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(&to, content).unwrap();
    }
}

// build a throwaway repo: commit `base`, overlay `head` as a second commit, diff the branch against base
// NOTE: This fixture was generated by a LLM
fn changes_fixture(base: &[(&str, &str)], head: &[(&str, &str)], tag: &str) -> ChangesReport {
    let dir = std::env::temp_dir().join(format!("ccc-changes-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    write_files(&dir, base);
    run(&dir, &["git", "init", "-q"]);
    commit_all(&dir, "base");
    let base_sha = rev_head(&dir);
    write_files(&dir, head);
    commit_all(&dir, "branch work");
    let opts = ChangesOptions {
        base: Some(base_sha),
        service_flags: vec![],
        worktree: false,
        prompts: false,
        deps: false,
    };
    let report = changes(&dir, ".", &opts).unwrap_or_else(|e| panic!("{tag}: {e}"));
    let _ = fs::remove_dir_all(&dir);
    report
}

const PAIR_MAP_JSON: &str = r#"{ "services": { "api": ["api/**"], "lib": ["lib/**"] } }"#;

struct PairFixture {
    lang: &'static str,
    main_fn: &'static str,
    helper: &'static str,
    // the test function `main_fn` should be attributed to
    test_fn: &'static str,
    base: &'static [(&'static str, &'static str)],
    head: &'static [(&'static str, &'static str)],
}

// Each `ccc scan` language tells one story (charge gains a fee helper only its tested caller calls), asserted exactly.
// NOTE: These fixtures were generated by a LLM
#[test]
fn changes_language_pair_fixtures() {
    const LANGS: &[PairFixture] = &[
        PairFixture {
            lang: "python",
            main_fn: "charge",
            helper: "fee",
            test_fn: "test_charge",
            base: &[
                (
                    "api/api.py",
                    "from lib.money import charge\n\n\ndef handle():\n    return charge(100)\n",
                ),
                (
                    "lib/money.py",
                    "def charge(cents):\n    \"\"\"Charge an amount in cents.\"\"\"\n    return cents\n",
                ),
                (
                    "lib/tests/test_money.py",
                    "from lib.money import charge\n\n\ndef test_charge():\n    assert charge(1) >= 1\n",
                ),
            ],
            head: &[(
                "lib/money.py",
                "def charge(cents):\n    \"\"\"Charge an amount in cents, now with a fee.\"\"\"\n    return cents + fee()\n\n\ndef fee():\n    \"\"\"Flat fee.\"\"\"\n    return 30\n",
            )],
        },
        PairFixture {
            lang: "javascript",
            main_fn: "charge",
            helper: "fee",
            test_fn: "test(\"charge\")",
            base: &[
                (
                    "api/api.js",
                    "import { charge } from \"../lib/pay.js\";\n\nexport function handle() { return charge(100); }\n",
                ),
                (
                    "lib/pay.js",
                    "// Charge an amount in cents.\nexport function charge(cents) { return cents; }\n",
                ),
                (
                    "lib/pay.test.js",
                    "import { charge } from \"./pay.js\";\n\ntest(\"charge\", () => { expect(charge(1)).toBeGreaterThan(0); });\n",
                ),
            ],
            head: &[(
                "lib/pay.js",
                "// Charge an amount in cents, now with a fee.\nexport function charge(cents) { return cents + fee(); }\n\n// flat fee\nfunction fee() { return 30; }\n",
            )],
        },
        PairFixture {
            lang: "typescript",
            main_fn: "charge",
            helper: "fee",
            test_fn: "test(\"charge\")",
            base: &[
                (
                    "api/api.ts",
                    "import { charge } from \"../lib/pay\";\n\nexport function handle(): number { return charge(100); }\n",
                ),
                (
                    "api/view.tsx",
                    "import { charge } from \"../lib/pay\";\n\nexport function Price() { return <span>{charge(100)}</span>; }\n",
                ),
                (
                    "lib/pay.ts",
                    "// Charge an amount in cents.\nexport function charge(cents: number): number { return cents; }\n",
                ),
                (
                    "lib/pay.test.ts",
                    "import { charge } from \"./pay\";\n\ntest(\"charge\", () => { expect(charge(1)).toBeGreaterThan(0); });\n",
                ),
            ],
            head: &[(
                "lib/pay.ts",
                "// Charge an amount in cents, now with a fee.\nexport function charge(cents: number): number { return cents + fee(); }\n\n// flat fee\nfunction fee(): number { return 30; }\n",
            )],
        },
        PairFixture {
            lang: "go",
            main_fn: "Charge",
            helper: "fee",
            test_fn: "TestCharge",
            base: &[
                (
                    "api/main.go",
                    "package main\n\nfunc handle() int { return money.Charge(100) }\n",
                ),
                (
                    "lib/money.go",
                    "package money\n\n// Charge an amount in cents.\nfunc Charge(cents int) int { return cents }\n",
                ),
                (
                    "lib/money_test.go",
                    "package money\n\nimport \"testing\"\n\nfunc TestCharge(t *testing.T) {\n\tif Charge(1) < 1 {\n\t\tt.Fail()\n\t}\n}\n",
                ),
            ],
            head: &[(
                "lib/money.go",
                "package money\n\n// Charge an amount in cents, now with a fee.\nfunc Charge(cents int) int { return cents + fee() }\n\n// flat fee.\nfunc fee() int { return 30 }\n",
            )],
        },
        PairFixture {
            lang: "cpp",
            main_fn: "charge",
            helper: "fee",
            // gtest selects it as `Charge.Works`; a plain function in a `_test.cpp` file is no test any runner runs
            test_fn: "Charge.Works",
            base: &[
                (
                    "api/api.cpp",
                    "double handle() { return billing::charge(100.0); }\n",
                ),
                (
                    "lib/charge.cpp",
                    "namespace billing {\n// Charge an amount in cents.\ndouble charge(double cents) { return cents; }\n}\n",
                ),
                (
                    "lib/charge_test.cpp",
                    "TEST(Charge, Works) { EXPECT_GE(billing::charge(1.0), 1.0); }\n",
                ),
            ],
            head: &[(
                "lib/charge.cpp",
                "namespace billing {\n// Charge an amount in cents, now with a fee.\ndouble charge(double cents) { return cents + fee(); }\n// Flat fee.\ndouble fee() { return 30.0; }\n}\n",
            )],
        },
    ];
    for fx in LANGS {
        let (lang, main_fn, helper) = (fx.lang, fx.main_fn, fx.helper);
        let mut base = vec![(".ccc/map.json", PAIR_MAP_JSON)];
        base.extend_from_slice(fx.base);
        let report = changes_fixture(&base, fx.head, lang);

        assert_eq!(report.services_to_test, vec!["api", "lib"], "{lang}");
        let edge = report
            .edges
            .iter()
            .find(|e| e.from == "api" && e.to == "lib")
            .unwrap_or_else(|| panic!("{lang}: api -> lib edge missing"));
        assert!(
            edge.symbols.iter().any(|s| s.symbol == main_fn),
            "{lang}: edge evidence should name {main_fn}"
        );
        let main = report
            .changed_functions
            .iter()
            .find(|f| f.function == main_fn)
            .unwrap_or_else(|| panic!("{lang}: {main_fn} not in changed functions"));
        assert!(main.tested, "{lang}: {main_fn} is referenced from a test");
        assert_eq!(
            main.tested_by,
            vec![fx.test_fn],
            "{lang}: {main_fn} should name the test that exercises it"
        );
        assert_eq!(main.called_from, vec!["api"], "{lang}");
        assert_eq!(main.coverage, Coverage::Direct, "{lang}");
        // The new helper no test calls is still run by the test that calls `charge`: one call below it.
        // `ccc-changes/1` listed it as untested, and `--fail-untested` failed the build over tested code.
        let fee = report
            .changed_functions
            .iter()
            .find(|f| f.function == helper)
            .unwrap_or_else(|| panic!("{lang}: {helper} not in changed functions"));
        assert_eq!(fee.coverage, Coverage::Reachable, "{lang}");
        assert_eq!(fee.distance, Some(1), "{lang}");
        assert_eq!(fee.reached_via, vec![main_fn], "{lang}");
        assert!(fee.tested && fee.tested_by.is_empty(), "{lang}: reached, but no test calls it directly");
        let reached_by: Vec<&str> = fee.reached_by.iter().map(|s| s.test.as_str()).collect();
        assert_eq!(reached_by, vec![fx.test_fn], "{lang}");
        assert!(report.untested.is_empty(), "{lang}: {:?}", report.untested);
        assert_eq!((report.counts.reachable, report.counts.untested), (1, 0), "{lang}");
    }
}

// Three services: gateway calls billing and depends on auth; charge gains an untested fee helper. Exact report.
// NOTE: These fixtures were also generated by a LLM
#[test]
fn changes_three_services_fixture() {
    const MAP_JSON: &str = r#"{
  "services": {
    "auth":    ["auth/**"],
    "billing": ["billing/**"],
    "gateway": ["gateway/**"]
  },
  "relatives": { "gateway": ["auth"] }
}"#;
    let base: &[(&str, &str)] = &[
        (".ccc/map.json", MAP_JSON),
        (
            "gateway/src/main.rs",
            // both calls are qualified: bare `charge(100)` would not
            // compile here, and must not resolve either
            "fn handle() -> u64 { billing::charge(100) + billing::refund(5) }\n",
        ),
        (
            "auth/src/lib.rs",
            "pub fn verify_token(t: &str) -> bool { !t.is_empty() }\n",
        ),
        (
            "billing/src/charge.rs",
            "/// Charge an amount in cents.\npub fn charge(cents: u64) -> u64 { cents }\n/// Refund an amount.\npub fn refund(cents: u64) -> u64 { cents }\n",
        ),
    ];
    let head: &[(&str, &str)] = &[(
        "billing/src/charge.rs",
        "/// Charge an amount in cents, now with a fee.\npub fn charge(cents: u64) -> u64 { cents + fee() }\n/// Refund an amount.\npub fn refund(cents: u64) -> u64 { cents }\n/// Flat fee.\nfn fee() -> u64 { 30 }\n",
    )];
    let report = changes_fixture(base, head, "rust-demo");

    assert_eq!(report.services, vec!["auth", "billing", "gateway"]);

    // gateway -> billing detected with evidence; gateway -> auth declared
    assert_eq!(report.edges.len(), 2);
    let detected = report
        .edges
        .iter()
        .find(|e| e.from == "gateway" && e.to == "billing")
        .expect("gateway -> billing edge");
    assert!(!detected.declared);
    let symbols: Vec<&str> = detected.symbols.iter().map(|s| s.symbol.as_str()).collect();
    assert_eq!(symbols, vec!["charge", "refund"]);
    let declared = report
        .edges
        .iter()
        .find(|e| e.from == "gateway" && e.to == "auth")
        .expect("gateway -> auth edge");
    assert!(declared.declared);
    // nothing in gateway calls auth here, so the analysis ran and found
    // nothing - `detected` says so rather than the edge being unexplained
    assert!(!declared.detected);
    assert!(declared.symbols.is_empty());
    // the detected edge is not marked declared, and vice versa - they are
    // independent facts, not alternatives
    assert!(detected.detected && !detected.declared);

    // billing changed; gateway calls it; auth calls nobody -> excluded
    assert_eq!(report.services_to_test, vec!["billing", "gateway"]);
    let gw = report
        .impact
        .iter()
        .find(|i| i.service == "gateway")
        .expect("gateway impact");
    assert_eq!(gw.reason, "dependency");
    assert_eq!(gw.path, vec!["billing", "gateway"]);

    // function granularity: charge + new fee changed, refund untouched
    let names: Vec<&str> = report
        .changed_functions
        .iter()
        .map(|f| f.function.as_str())
        .collect();
    assert_eq!(names, vec!["charge", "fee"]);
    let charge = &report.changed_functions[0];
    assert_eq!(charge.called_from, vec!["gateway"]);
    assert!(!charge.tested);
    assert_eq!(report.counts.untested, 2);
    assert!(report.unassigned_files.is_empty());
    // every edge here is carried by real evidence
    assert!(detected.symbols.iter().all(|s| s.via == "qualifier"), "{:?}",
        detected.symbols.iter().map(|s| &s.via).collect::<Vec<_>>());
    assert!(report.unresolved_calls.is_empty());
}

// End to end, in a real repo: a typed call with no evidence must not
// become an edge, and must be reported so the gap is visible.
#[test]
fn typed_bare_call_is_reported_not_invented() {
    const CFG: &str = r#"{ "services": { "billing": ["billing/**"], "gateway": ["gateway/**"] } }"#;
    let base: &[(&str, &str)] = &[
        (".ccc/map.json", CFG),
        ("billing/src/charge.rs", "pub fn charge(c: u64) -> u64 { c }\n"),
        // no `use`, no qualifier: this does not compile, and the old rule
        // still produced a gateway -> billing edge from the name alone
        ("gateway/src/main.rs", "fn handle() -> u64 { charge(100) }\n"),
    ];
    let head: &[(&str, &str)] = &[(
        "billing/src/charge.rs",
        "pub fn charge(c: u64) -> u64 { c + 1 }\n",
    )];
    let report = changes_fixture(base, head, "bare-call");
    assert!(
        report.edges.is_empty(),
        "a bare name is not evidence: {:?}",
        report.edges.iter().map(|e| (&e.from, &e.to)).collect::<Vec<_>>()
    );
    let u = report
        .unresolved_calls
        .iter()
        .find(|u| u.symbol == "charge")
        .expect("the dropped call must be reported");
    assert_eq!(u.from, "gateway");
    assert_eq!(u.reason, "no-evidence");
    assert_eq!(u.candidates, vec!["billing"]);
    // and gateway is not dragged into the test set on a phantom edge
    assert_eq!(report.services_to_test, vec!["billing"]);
}

// The typed path: the receiver's declared type picks the right service
// even when the method name is defined in several of them.
#[test]
fn receiver_type_disambiguates_across_services() {
    const CFG: &str = r#"{ "services": { "billing": ["billing/**"], "auth": ["auth/**"], "gateway": ["gateway/**"] } }"#;
    let base: &[(&str, &str)] = &[
        (".ccc/map.json", CFG),
        (
            "billing/ledger.rs",
            "pub struct Ledger;\nimpl Ledger { pub fn post(&self, n: u64) -> u64 { n } }\n",
        ),
        // `post` also exists in auth, so the bare name is ambiguous
        (
            "auth/session.rs",
            "pub struct Session;\nimpl Session { pub fn post(&self, n: u64) -> u64 { n } }\n",
        ),
        (
            "gateway/main.rs",
            "use billing::ledger::Ledger;\nfn handle(led: &Ledger) -> u64 { led.post(1) }\n",
        ),
    ];
    let head: &[(&str, &str)] = &[(
        "billing/ledger.rs",
        "pub struct Ledger;\nimpl Ledger { pub fn post(&self, n: u64) -> u64 { n + 1 } }\n",
    )];
    let report = changes_fixture(base, head, "recv-type");

    let edge = report
        .edges
        .iter()
        .find(|e| e.from == "gateway" && e.to == "billing")
        .expect("gateway -> billing via the receiver's type");
    // resolved through `Ledger`, not through the ambiguous name `post`
    let post = edge.symbols.iter().find(|s| s.symbol == "post").expect("post");
    assert_eq!(post.via, "receiver-type");
    // and no edge to auth, which defines the same method name
    assert!(!report.edges.iter().any(|e| e.to == "auth"), "auth must not match");
    // the `&Ledger` parameter is itself a typed dependency
    assert!(edge.symbols.iter().any(|s| s.kind == "type" && s.symbol == "Ledger"));
}

// Go, C++ and TypeScript resolve through their own module systems.
#[test]
fn typed_languages_resolve_by_module_and_receiver() {
    const CFG: &str = r#"{ "services": { "lib": ["lib/**"], "api": ["api/**"] } }"#;

    // go: the qualifier names the `package`, not the service or the file
    let report = changes_fixture(
        &[
            (".ccc/map.json", CFG),
            ("lib/money.go", "package money\n\ntype Ledger struct{}\n\nfunc (l *Ledger) Charge(c int) int { return c }\n"),
            ("api/main.go", "package main\n\nimport \"acme/lib/money\"\n\nfunc handle() int {\n\tvar led money.Ledger\n\treturn led.Charge(1)\n}\n"),
        ],
        &[("lib/money.go", "package money\n\ntype Ledger struct{}\n\nfunc (l *Ledger) Charge(c int) int { return c + 1 }\n")],
        "go-typed",
    );
    let go_edge = report.edges.iter().find(|e| e.from == "api" && e.to == "lib")
        .expect("go api -> lib");
    assert!(go_edge.symbols.iter().any(|s| s.symbol == "Charge"), "{:?}",
        go_edge.symbols.iter().map(|s| &s.symbol).collect::<Vec<_>>());

    // typescript: `new Gateway()` types the receiver
    let report = changes_fixture(
        &[
            (".ccc/map.json", CFG),
            ("lib/wire.ts", "export class Gateway { send(n: number): number { return n; } }\n"),
            ("api/app.ts", "import { Gateway } from \"../lib/wire\";\nexport function go(): number {\n  const g = new Gateway();\n  return g.send(1);\n}\n"),
        ],
        &[("lib/wire.ts", "export class Gateway { send(n: number): number { return n + 1; } }\n")],
        "ts-typed",
    );
    let ts_edge = report.edges.iter().find(|e| e.from == "api" && e.to == "lib")
        .expect("ts api -> lib");
    assert!(ts_edge.symbols.iter().any(|s| s.symbol == "send" && s.via == "receiver-type"),
        "{:?}", ts_edge.symbols.iter().map(|s| (&s.symbol, &s.via)).collect::<Vec<_>>());

    // c++: the qualifier names a namespace
    let report = changes_fixture(
        &[
            (".ccc/map.json", CFG),
            ("lib/acct.cpp", "namespace billing {\ndouble debit(double a) { return a; }\n}\n"),
            ("api/main.cpp", "double handle() { return billing::debit(1.0); }\n"),
        ],
        &[("lib/acct.cpp", "namespace billing {\ndouble debit(double a) { return a + 1; }\n}\n")],
        "cpp-typed",
    );
    let cpp_edge = report.edges.iter().find(|e| e.from == "api" && e.to == "lib")
        .expect("cpp api -> lib");
    assert!(cpp_edge.symbols.iter().any(|s| s.symbol == "debit" && s.via == "qualifier"));
}

// A call through a go interface runs whichever type the value is, and go never says which types those are: each
// that has the interface's methods may be. Reported with the services that hold them - never drawn as an edge,
// which would say the call goes there. Go's own `error` is no different.
#[test]
fn a_call_through_a_go_interface_is_reported_with_its_implementations() {
    const CFG: &str = r#"{ "services": { "lib": ["lib/**"], "api": ["api/**"] } }"#;
    let lib = |n: &str| {
        format!(
            "package store\n\ntype Mem struct{{}}\n\nfunc (m *Mem) Put(k string) error {{ return nil }}\n\n\
             type Fault struct{{}}\n\nfunc (f *Fault) Error() string {{ return \"{n}\" }}\n"
        )
    };
    let report = changes_fixture(
        &[
            (".ccc/map.json", CFG),
            ("lib/store.go", lib("a").as_str()),
            (
                "api/main.go",
                "package main\n\ntype Store interface {\n\tPut(k string) error\n}\n\n\
                 func save(s Store) error {\n\treturn s.Put(\"k\")\n}\n\n\
                 func describe(err error) string {\n\treturn err.Error()\n}\n",
            ),
        ],
        &[("lib/store.go", lib("b").as_str())],
        "go-dispatch",
    );
    assert!(!report.edges.iter().any(|e| e.from == "api" && e.to == "lib"), "a maybe is no edge");
    let mut unresolved: Vec<_> =
        report.unresolved_calls.iter().map(|u| (u.symbol.as_str(), u.reason.as_str(), u.candidates.clone())).collect();
    unresolved.sort();
    assert_eq!(
        unresolved,
        [("Error", "dispatch", vec!["lib".to_string()]), ("Put", "dispatch", vec!["lib".to_string()])]
    );
}

// Two services each keep a `store` package with a `Get`; the caller's import names which one it means,
// and `http.Get` is no project call. Checked with one module for the repo and one per service.
#[test]
fn go_imports_tell_same_named_packages_apart() {
    const CFG: &str = r#"{ "services": {
        "billing": ["services/billing"],
        "inventory": ["services/inventory"],
        "gateway": ["services/gateway"] } }"#;
    let store = |body: &str| format!("package store\n\nfunc Get(id string) string {{ return {body} }}\n");
    let layouts: [(&str, Vec<(&str, &str)>, &str, &str); 2] = [
        (
            "go-one-module",
            vec![("go.mod", "module example.com/shop\n\ngo 1.22\n")],
            "example.com/shop/services/billing/store",
            "example.com/shop/services/inventory/store",
        ),
        (
            "go-work",
            vec![
                ("go.work", "go 1.22\n\nuse (\n\t./services/billing\n\t./services/inventory\n\t./services/gateway\n)\n"),
                ("services/billing/go.mod", "module example.com/billing\n\ngo 1.22\n"),
                ("services/inventory/go.mod", "module example.com/inventory\n\ngo 1.22\n"),
                ("services/gateway/go.mod", "module example.com/gateway\n\ngo 1.22\n"),
            ],
            "example.com/billing/store",
            "example.com/inventory/store",
        ),
    ];
    for (layout, modules, billing_store, inventory_store) in layouts {
        let own = store("id");
        let other = store("\"\"");
        let lookup = format!(
            "package billing\n\nimport \"{billing_store}\"\n\nfunc Lookup(id string) string {{ return store.Get(id) }}\n"
        );
        let stock = format!(
            "package gateway\n\nimport (\n\t\"net/http\"\n\n\t\"{inventory_store}\"\n)\n\n\
             func Stock(id string) string {{\n\t_, _ = http.Get(\"http://inventory\")\n\treturn store.Get(id)\n}}\n"
        );
        let mut base: Vec<(&str, &str)> = vec![
            (".ccc/map.json", CFG),
            ("services/billing/store/store.go", own.as_str()),
            ("services/billing/lookup.go", lookup.as_str()),
            ("services/inventory/store/store.go", other.as_str()),
            ("services/gateway/stock.go", stock.as_str()),
        ];
        base.extend(modules);
        let changed = store("id + \"!\"");
        let report = changes_fixture(&base, &[("services/billing/store/store.go", changed.as_str())], layout);

        let edges: Vec<String> = report.edges.iter().map(|e| format!("{} -> {}", e.from, e.to)).collect();
        assert!(!edges.iter().any(|e| e == "billing -> inventory"), "{layout}: billing calls its own store: {edges:?}");
        assert!(!edges.iter().any(|e| e == "gateway -> billing"), "{layout}: {edges:?}");
        let to_inventory = report
            .edges
            .iter()
            .find(|e| e.from == "gateway" && e.to == "inventory")
            .unwrap_or_else(|| panic!("{layout}: gateway imports inventory's store: {edges:?}"));
        assert!(to_inventory.symbols.iter().any(|s| s.symbol == "Get" && s.via == "qualifier"));
        // neither an edge nor an unresolved call: the standard library's
        let unresolved: Vec<_> = report.unresolved_calls.iter().map(|u| (&u.from, &u.symbol, &u.reason)).collect();
        assert!(unresolved.is_empty(), "{layout}: {unresolved:?}");
        // so a change to billing's store puts billing alone at risk
        assert_eq!(report.services_to_test, vec!["billing".to_string()], "{layout}");
    }
}

// A relative import names a path beside the importing file: a call into the caller's own `store`
// stays local, and an import of `../billing/store` is an edge to billing.
#[test]
fn relative_imports_tell_same_named_modules_apart() {
    const CFG: &str = r#"{ "services": { "billing": ["billing"], "inventory": ["inventory"] } }"#;
    let edges = |r: &ChangesReport| -> Vec<(String, String)> {
        r.edges.iter().map(|e| (e.from.clone(), e.to.clone())).collect()
    };

    let report = changes_fixture(
        &[
            (".ccc/map.json", CFG),
            ("billing/store.ts", "export function get(id: string): string { return id; }\n"),
            (
                "billing/lookup.ts",
                "import { get } from \"./store\";\nexport function lookup(id: string): string { return get(id); }\n",
            ),
            ("inventory/store.ts", "export function get(id: string): string { return \"\"; }\n"),
            (
                "inventory/report.ts",
                "import * as billing from \"../billing/store\";\nexport function report(id: string): string { return billing.get(id); }\n",
            ),
        ],
        &[("billing/store.ts", "export function get(id: string): string { return id + \"!\"; }\n")],
        "ts-relative",
    );
    assert_eq!(edges(&report), vec![("inventory".to_string(), "billing".to_string())], "typescript");

    let report = changes_fixture(
        &[
            (".ccc/map.json", CFG),
            ("billing/__init__.py", ""),
            ("billing/store.py", "def get(i):\n    return i\n"),
            ("billing/lookup.py", "from .store import get\n\n\ndef lookup(i):\n    return get(i)\n"),
            ("inventory/__init__.py", ""),
            ("inventory/store.py", "def get(i):\n    return ''\n"),
            ("inventory/report.py", "from . import store\n\n\ndef report(i):\n    return store.get(i)\n"),
        ],
        &[("billing/store.py", "def get(i):\n    return i + '!'\n")],
        "py-relative",
    );
    assert_eq!(edges(&report), Vec::<(String, String)>::new(), "python");
}

#[test]
fn changes_end_to_end_git() {
    let dir = std::env::temp_dir().join(format!("ccc-changes-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("billing/src")).unwrap();
    fs::create_dir_all(dir.join("gateway/src")).unwrap();
    fs::create_dir_all(dir.join(".ccc")).unwrap();

    fs::write(
        dir.join(".ccc/map.json"),
        r#"{ "services": { "billing": ["billing/**"], "gateway": ["gateway/**"] } }"#,
    )
    .unwrap();
    fs::write(
        dir.join("billing/src/charge.rs"),
        "pub fn charge(cents: u64) -> u64 { cents }\n",
    )
    .unwrap();
    fs::write(
        dir.join("gateway/src/main.rs"),
        "fn handle() -> u64 { billing::charge(100) }\n",
    )
    .unwrap();

    run(&dir, &["git", "init", "-q"]);
    commit_all(&dir, "base");
    let base_sha = rev_head(&dir);

    // change the cross-called function on the "branch"
    fs::write(
        dir.join("billing/src/charge.rs"),
        "pub fn charge(cents: u64) -> u64 { cents + 30 }\n",
    )
    .unwrap();
    commit_all(&dir, "add fee");

    let opts = ChangesOptions {
        base: Some(base_sha.clone()),
        service_flags: vec![],
        worktree: false,
        prompts: false,
        deps: false,
    };
    let report = changes(&dir, ".", &opts).unwrap();

    assert_eq!(report.services, vec!["billing", "gateway"]);
    assert_eq!(report.services_to_test, vec!["billing", "gateway"]);
    let edge = report
        .edges
        .iter()
        .find(|e| e.from == "gateway" && e.to == "billing")
        .expect("gateway -> billing edge");
    assert!(edge.symbols.iter().any(|s| s.symbol == "charge"));
    let f = report
        .changed_functions
        .iter()
        .find(|f| f.function == "charge")
        .expect("charge should be a changed function");
    assert!(!f.tested, "no tests exist yet");
    assert_eq!(f.called_from, vec!["gateway"]);
    assert_eq!(report.untested.len(), 1);

    // add a test referencing charge - untested drains
    fs::create_dir_all(dir.join("billing/tests")).unwrap();
    fs::write(
        dir.join("billing/tests/charge_test.rs"),
        "#[test]\nfn charges() { assert_eq!(billing::charge(1), 31); }\n",
    )
    .unwrap();
    commit_all(&dir, "test charge");
    let report2 = changes(&dir, ".", &opts).unwrap();
    let f2 = report2
        .changed_functions
        .iter()
        .find(|f| f.function == "charge")
        .expect("charge still changed vs base");
    assert!(f2.tested, "test reference should mark it tested");
    assert_eq!(f2.tested_by, vec!["charges"], "the test fn should be named");
    assert!(report2.untested.iter().all(|f| f.function != "charge"));

    let _ = fs::remove_dir_all(&dir);
}

// keep the helper used (constructing Indexes without test_called noise)
#[test]
fn edge_rule_ignores_unknown_symbols() {
    let idx = test_idx(
        BTreeMap::new(),
        vec![call("a", "nowhere", None, true)],
    );
    let (edges, callers, unresolved) = detect_edges(&idx, &BTreeMap::new());
    assert!(unresolved.is_empty(), "an unknown symbol is not a dependency");
    assert!(edges.is_empty());
    assert!(callers.is_empty());
}
