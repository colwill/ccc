use super::*;
use crate::languages::Language;
use crate::scan;
use std::path::PathBuf;

// a throwaway directory that cleans up on drop
struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("ccc-cov-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn caches(label: &str, files: &[(&str, &str)]) -> (Dir, Vec<FileCache>) {
    let dir = Dir::new(label);
    for (name, body) in files {
        let to = dir.0.join(name);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(&to, body).unwrap();
    }
    let found = scan::collect_files(&dir.0).unwrap();
    let caches = scan::build_caches(&dir.0, &found);
    (dir, caches)
}

fn index(caches: &[FileCache]) -> CoverageIndex {
    build(caches, &[], &ContractIndex::default())
}

// A python test through the generated stub exercises the go handler behind it. The family rule
// refuses that pairing for every other call: without the schema these are two unrelated functions.
#[test]
fn a_test_through_an_rpc_stub_covers_the_handler_in_another_language() {
    let (_dir, caches) = caches(
        "rpc",
        &[
            ("proto/billing.proto", "syntax = \"proto3\";\npackage acme.billing.v1;\nmessage CreateInvoiceRequest { string customer = 1; }\nmessage Invoice { string id = 1; }\nservice Billing { rpc CreateInvoice(CreateInvoiceRequest) returns (Invoice); }\n"),
            ("svc/server.go", "package svc\nimport billingv1 \"github.com/acme/gen/acme/billing/v1\"\ntype server struct{}\nfunc (s *server) CreateInvoice(ctx context.Context, req *billingv1.CreateInvoiceRequest) (*billingv1.Invoice, error) {\n\treturn nil, nil\n}\n"),
            (
                "tests/test_billing.py",
                "from acme.billing.v1 import billing_pb2_grpc\n\
                 def test_create_invoice(channel):\n\
                 \x20   stub = billing_pb2_grpc.BillingStub(channel)\n\
                 \x20   stub.CreateInvoice(None)\n",
            ),
        ],
    );
    let handler = def(&caches, "svc/server.go", "CreateInvoice");
    let schema = def(&caches, "proto/billing.proto", "CreateInvoice");

    assert!(!index(&caches).is_covered(handler), "no schema index, no link");

    let contracts = ContractIndex::build(&caches, &[]);
    let cov = build(&caches, &[], &contracts);
    for d in [handler, schema] {
        let by: Vec<(&str, &str)> = cov
            .covering(d)
            .iter()
            .map(|r| (r.site.name.as_str(), r.evidence.label()))
            .collect();
        assert_eq!(by, vec![("test_create_invoice", "rpc")]);
    }
}

fn def(caches: &[FileCache], file: &str, name: &str) -> (usize, usize) {
    let fi = caches
        .iter()
        .position(|c| path_str(&c.rel_path) == file)
        .unwrap_or_else(|| panic!("no cache for {file}"));
    let ki = caches[fi]
        .funcs
        .iter()
        .position(|f| f.name == name)
        .unwrap_or_else(|| panic!("no fn {name} in {file}"));
    (fi, ki)
}

// the reported bug: a Rust test writing a fixture must not be presented as
// covering a TypeScript method that happens to be called `write`
#[test]
fn a_stdlib_call_in_a_rust_test_does_not_cover_a_typescript_method() {
    let (_dir, caches) = caches("a_stdlib_call_in_a_rust_test_does_not_cover_a_typescript_method", &[
        (
            "src/insights.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn triggers_follow_the_diff() {\n        std::fs::write(&p, \"x\").unwrap();\n    }\n}\n",
        ),
        (
            "ext/log.ts",
            "export class Log {\n  private write(kind: string, message: string): void {\n    this.channel.appendLine(message);\n  }\n}\n",
        ),
    ]);
    let idx = index(&caches);
    assert!(!idx.is_covered(def(&caches, "ext/log.ts", "write")));
    assert!(idx.external_calls() >= 1, "the std::fs::write call should be counted as external");
}

// the same call must not attach to a same-language function either: it
// leaves the project, so it covers nothing at all
#[test]
fn an_external_qualifier_covers_nothing_in_its_own_language() {
    let (_dir, caches) = caches("an_external_qualifier_covers_nothing_in_its_own_language", &[(
        "src/io.rs",
        "pub fn write(p: &str) {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn writes() {\n        std::fs::write(\"a\", \"b\").unwrap();\n    }\n}\n",
    )]);
    let idx = index(&caches);
    assert!(!idx.is_covered(def(&caches, "src/io.rs", "write")));
}

// a receiver the project never defines is not this project's method
#[test]
fn a_lock_guard_is_not_a_covered_method() {
    let (_dir, caches) = caches("a_lock_guard_is_not_a_covered_method", &[(
        "src/serve.rs",
        "pub struct Map;\nimpl Map {\n    pub fn write(&self) {}\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn opt_in() {\n        let state: std::sync::RwLock<u8> = Default::default();\n        state.write().unwrap();\n    }\n}\n",
    )]);
    let idx = index(&caches);
    assert!(!idx.is_covered(def(&caches, "src/serve.rs", "write")));
}

// the dominant genuine case: `mod tests` calling the function above it
#[test]
fn a_test_module_covers_the_function_beside_it() {
    let (_dir, caches) = caches("a_test_module_covers_the_function_beside_it", &[(
        "src/parse.rs",
        "pub fn parse(s: &str) -> usize { s.len() }\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn parses_headers() {\n        assert_eq!(parse(\"ab\"), 2);\n    }\n}\n",
    )]);
    let idx = index(&caches);
    let refs = idx.covering(def(&caches, "src/parse.rs", "parse"));
    assert_eq!(refs.len(), 1, "expected one covering test, got {refs:?}");
    assert_eq!(refs[0].site.name, "parses_headers");
    assert_eq!(refs[0].evidence, Evidence::SameFile);
}

// `super::parse(..)` names the function above it, not another project
#[test]
fn a_relative_qualifier_is_not_external() {
    let (_dir, caches) = caches("a_relative_qualifier_is_not_external", &[(
        "src/parse.rs",
        "pub fn parse(s: &str) -> usize { s.len() }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn parses() {\n        assert_eq!(super::parse(\"ab\"), 2);\n    }\n}\n",
    )]);
    let idx = index(&caches);
    assert!(idx.is_covered(def(&caches, "src/parse.rs", "parse")));
}

// a qualifier naming the defining file resolves across files
#[test]
fn a_qualifier_naming_the_defining_file_covers_it() {
    let (_dir, caches) = caches("a_qualifier_naming_the_defining_file_covers_it", &[
        ("src/parse.rs", "pub fn parse(s: &str) -> usize { s.len() }\n"),
        (
            "tests/parse_test.rs",
            "#[test]\nfn parses() {\n    assert_eq!(parse::parse(\"ab\"), 2);\n}\n",
        ),
    ]);
    let idx = index(&caches);
    let refs = idx.covering(def(&caches, "src/parse.rs", "parse"));
    assert_eq!(refs.len(), 1, "expected one covering test, got {refs:?}");
    assert_eq!(refs[0].evidence, Evidence::Qualifier);
}

// two same-named functions in one family, one qualifier: no link at all
#[test]
fn ambiguous_evidence_covers_nothing() {
    let (_dir, caches) = caches("ambiguous_evidence_covers_nothing", &[
        ("src/a/parse.rs", "pub fn run() {}\n"),
        ("src/b/parse.rs", "pub fn run() {}\n"),
        (
            "tests/run_test.rs",
            "#[test]\nfn runs() {\n    parse::run();\n}\n",
        ),
    ]);
    let idx = index(&caches);
    assert!(!idx.is_covered(def(&caches, "src/a/parse.rs", "run")));
    assert!(!idx.is_covered(def(&caches, "src/b/parse.rs", "run")));
}

// A bare name is not evidence in any language: a call no import, qualifier or receiver ties to a definition
// stays unresolved however few definitions share its name - and is counted, so the gap is visible
#[test]
fn an_untyped_language_gets_no_name_only_fallback() {
    let (_dir, caches) = caches("an_untyped_language_gets_no_name_only_fallback", &[
        ("app/money.py", "def charge(n):\n    return n\n"),
        ("tests/test_money.py", "def test_charge():\n    assert charge(1) == 1\n"),
    ]);
    let idx = index(&caches);
    let d = def(&caches, "app/money.py", "charge");
    assert!(!idx.is_covered(d));
    assert!(idx.maybe(d).is_empty(), "no evidence is not a maybe either");
    assert_eq!(idx.unresolved_calls(), 1);
    // the import is the evidence
    let (_dir2, caches) = self::caches("an_untyped_language_import", &[
        ("app/money.py", "def charge(n):\n    return n\n"),
        ("tests/test_money.py", "from app.money import charge\ndef test_charge():\n    assert charge(1) == 1\n"),
    ]);
    let idx = index(&caches);
    let refs = idx.covering(def(&caches, "app/money.py", "charge"));
    assert_eq!(refs.iter().map(|r| (r.site.name.as_str(), r.evidence)).collect::<Vec<_>>(), [("test_charge", Evidence::Import)]);
}

// a typed language does not: a bare name is not evidence there
#[test]
fn a_typed_language_gets_no_name_only_fallback() {
    let (_dir, caches) = caches("a_typed_language_gets_no_name_only_fallback", &[
        ("src/money.go", "package money\n\nfunc Charge(n int) int { return n }\n"),
        (
            "other/thing_test.go",
            "package other\n\nfunc TestCharge(t *testing.T) {\n\tCharge(1)\n}\n",
        ),
    ]);
    let idx = index(&caches);
    assert!(!idx.is_covered(def(&caches, "src/money.go", "Charge")));
}

// A test is the coverage, not something covered. A helper in a split-out
// `tests.rs`, called from the test beside it, used to read as covered.
#[test]
fn test_code_is_never_covered() {
    let (_dir, caches) = caches("test_code_is_never_covered", &[
        ("src/parse.rs", "pub fn parse(s: &str) -> usize { s.len() }\n"),
        (
            "src/parse/tests.rs",
            "fn sample() -> &'static str {\n    \"ab\"\n}\n#[test]\nfn parses() {\n    assert_eq!(parse::parse(sample()), 2);\n}\n",
        ),
    ]);
    let idx = index(&caches);
    for name in ["sample", "parses"] {
        let d = def(&caches, "src/parse/tests.rs", name);
        assert!(!idx.is_covered(d), "{name} is test code");
        assert!(idx.tested_by(d).is_empty(), "{name} is test code");
    }
    let refs = idx.covering(def(&caches, "src/parse.rs", "parse"));
    assert_eq!(refs.iter().map(|r| r.site.name.as_str()).collect::<Vec<_>>(), ["parses"], "the code under test still is");
}

// File-level setup in a test file runs what it calls, but under no test a runner can select: it is reported
// as where it is, never counted as coverage and never named as a test
#[test]
fn file_level_setup_names_no_test_and_says_where_it_is() {
    let (_dir, caches) = caches("file_level_setup_names_no_test_and_says_where_it_is", &[
        ("app/money.py", "def charge(n):\n    return n\n"),
        ("tests/test_money.py", "from app.money import charge\n\ncharge(1)\n"),
    ]);
    let idx = index(&caches);
    let d = def(&caches, "app/money.py", "charge");
    assert!(!idx.is_covered(d));
    assert!(idx.covering(d).is_empty());
    let at: Vec<(&str, usize, Option<&str>)> =
        idx.unattributed(d).iter().map(|u| (u.file.as_str(), u.line, u.helper.as_deref())).collect();
    assert_eq!(at, [("tests/test_money.py", 3, None)]);
}

// A helper beside the tests is not a test: what it calls is covered by the tests that call it, through it
#[test]
fn a_helper_credits_the_tests_that_call_it() {
    let (_dir, caches) = caches("a_helper_credits_the_tests_that_call_it", &[
        ("app/money.py", "def charge(n):\n    return n\n"),
        (
            "tests/test_money.py",
            "from app.money import charge\n\
             def make_account():\n    return charge(1)\n\
             def build():\n    return make_account()\n\
             def test_balance():\n    assert build() == 1\n",
        ),
    ]);
    let idx = index(&caches);
    let refs: Vec<(&str, Option<&str>, Evidence)> = idx
        .covering(def(&caches, "app/money.py", "charge"))
        .iter()
        .map(|r| (r.site.name.as_str(), r.via.as_deref(), r.evidence))
        .collect();
    assert_eq!(refs, [("test_balance", Some("make_account"), Evidence::Import)], "the helper is not the test");
    // a change to either helper reruns the test that reaches it
    for helper in ["make_account", "build"] {
        let through: Vec<&str> =
            idx.tests_through(def(&caches, "tests/test_money.py", helper)).iter().map(|r| r.site.name.as_str()).collect();
        assert_eq!(through, ["test_balance"], "{helper}");
    }
    assert_eq!(idx.total_tests(), 1, "two helpers and one test");
}

// A helper no runnable test is seen calling - a fixture its framework injects by name - still runs what it
// calls: that is reported where it is, never as coverage
#[test]
fn a_helper_no_test_calls_is_reported_not_counted() {
    let (_dir, caches) = caches("a_helper_no_test_calls_is_reported_not_counted", &[
        ("app/money.py", "def charge(n):\n    return n\n"),
        ("tests/conftest.py", "from app.money import charge\n\ndef account():\n    return charge(1)\n"),
        ("tests/test_money.py", "def test_balance(account):\n    assert account == 1\n"),
    ]);
    let idx = index(&caches);
    let d = def(&caches, "app/money.py", "charge");
    assert!(!idx.is_covered(d));
    let at: Vec<(&str, Option<&str>)> = idx.unattributed(d).iter().map(|u| (u.file.as_str(), u.helper.as_deref())).collect();
    assert_eq!(at, [("tests/conftest.py", Some("account"))]);
}

// Two definitions answering to one call are two the call may reach, and neither one it does: a maybe for
// each, never coverage for both and never coverage for the first
#[test]
fn a_call_two_definitions_answer_to_is_a_maybe() {
    let (_dir, caches) = caches("a_call_two_definitions_answer_to_is_a_maybe", &[
        (
            "app/money.py",
            "import sys\nif sys.platform == 'win32':\n    def charge(n):\n        return n\n\
             else:\n    def charge(n):\n        return n + 1\n",
        ),
        ("tests/test_money.py", "from app.money import charge\ndef test_charge():\n    assert charge(1)\n"),
    ]);
    let idx = index(&caches);
    let fi = caches.iter().position(|c| path_str(&c.rel_path) == "app/money.py").unwrap();
    let both: Vec<DefId> = (0..caches[fi].funcs.len()).map(|k| (fi, k)).collect();
    assert_eq!(both.len(), 2);
    for d in both {
        assert!(!idx.is_covered(d), "{d:?} is not known to be covered");
        let maybe: Vec<&str> = idx.maybe(d).iter().map(|r| r.site.name.as_str()).collect();
        assert_eq!(maybe, ["test_charge"], "{d:?}");
    }
}

// A segment naming the type settles which of a file's same-named methods a qualified call means
#[test]
fn a_qualifier_naming_the_type_settles_which_method() {
    let (_dir, caches) = caches("a_qualifier_naming_the_type_settles_which_method", &[
        ("src/ab.rs", "pub struct A;\npub struct B;\nimpl A {\n    pub fn new() -> A { A }\n}\nimpl B {\n    pub fn new() -> B { B }\n}\n"),
        ("tests/ab.rs", "#[test]\nfn makes_an_a() {\n    ab::A::new();\n}\n"),
    ]);
    let idx = index(&caches);
    let fi = caches.iter().position(|c| path_str(&c.rel_path) == "src/ab.rs").unwrap();
    let of = |owner: &str| (fi, caches[fi].funcs.iter().position(|f| f.owner.as_deref() == Some(owner)).unwrap());
    let refs: Vec<(&str, Evidence)> = idx.covering(of("A")).iter().map(|r| (r.site.name.as_str(), r.evidence)).collect();
    assert_eq!(refs, [("makes_an_a", Evidence::Qualifier)]);
    assert!(!idx.is_covered(of("B")));
    assert!(idx.maybe(of("B")).is_empty());
}

// A bare call takes no receiver, so it never reaches a method - however the package scope reads
#[test]
fn a_bare_call_never_reaches_a_method() {
    let (_dir, caches) = caches("a_bare_call_never_reaches_a_method", &[
        ("billing/ledger.go", "package billing\n\ntype Ledger struct{}\n\nfunc (l *Ledger) Post(n int) {}\n"),
        ("billing/ledger_test.go", "package billing\n\nfunc TestPost(t *testing.T) {\n\tPost(1)\n}\n"),
    ]);
    let idx = index(&caches);
    let d = def(&caches, "billing/ledger.go", "Post");
    assert!(!idx.is_covered(d));
    assert!(idx.maybe(d).is_empty());
}

// A registered callback is one test however many lines it calls from, and the suite counts tests, not helpers
#[test]
fn a_registered_callback_is_one_test_and_helpers_are_not_counted() {
    let (_dir, caches) = caches("a_registered_callback_is_one_test", &[
        ("app/money.ts", "export function charge(n: number): number {\n  return n;\n}\n"),
        (
            "tests/money.test.ts",
            "import { charge } from \"../app/money\";\n\
             function twice(n: number) {\n  return charge(n) + charge(n);\n}\n\
             it(\"charges\", () => {\n  charge(1);\n  expect(charge(2)).toBe(2);\n  twice(3);\n});\n",
        ),
    ]);
    let idx = index(&caches);
    let refs: Vec<(&str, usize, Option<&str>)> = idx
        .covering(def(&caches, "app/money.ts", "charge"))
        .iter()
        .map(|r| (r.site.name.as_str(), r.site.line, r.via.as_deref()))
        .collect();
    assert_eq!(refs, [("it(\"charges\")", 5, None)], "one test, where it is registered, by its own call - the strongest tie");
    assert_eq!(idx.total_tests(), 1);
}

// Measurement, not an assertion: the old bare-name join against the new one over this repository.
// Run with `cargo test coverage_delta -- --ignored --nocapture`.
#[test]
#[ignore]
fn coverage_delta() {
    // the repository root: tests run in the crate's own directory now
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let files = scan::collect_files(root).unwrap();
    let caches = scan::build_caches(root, &files);

    // the old relation: callee bare name -> test-context callers, global
    let mut test_callers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for c in &caches {
        let path = path_str(&c.rel_path);
        let file_is_test = is_test_path(&path);
        for call in &c.calls {
            if file_is_test || call.test_ctx || is_test_fn_name(&call.caller) {
                test_callers
                    .entry(call.name.clone())
                    .or_default()
                    .insert(call.caller.clone());
            }
        }
    }
    let cov = build(&caches, &[], &ContractIndex::default());

    let (mut before, mut after, mut total) = (0usize, 0usize, 0usize);
    let mut lost: Vec<(String, String, usize)> = Vec::new();
    let mut gained: Vec<(String, String)> = Vec::new();
    for (fi, c) in caches.iter().enumerate() {
        let path = path_str(&c.rel_path);
        for (ki, f) in c.funcs.iter().enumerate() {
            total += 1;
            let old = test_callers.contains_key(&f.name);
            let new = cov.is_covered((fi, ki));
            before += old as usize;
            after += new as usize;
            if old && !new {
                lost.push((path.clone(), f.name.clone(), test_callers[&f.name].len()));
            }
            if new && !old {
                gained.push((path.clone(), f.name.clone()));
            }
        }
    }
    println!("functions in map: {total}");
    println!("covered before (bare name): {before}");
    println!("covered after  (evidenced): {after}");
    println!("external test calls dropped: {}", cov.external_calls());
    println!("distinct tests in map: {}", cov.total_tests());
    println!("\nno longer covered: {}", lost.len());
    lost.sort_by(|a, b| b.2.cmp(&a.2));
    for (file, name, n) in lost.iter().take(20) {
        println!("  {file}::{name} (claimed {n} before)");
    }
    println!("\nnewly covered: {}", gained.len());
    for (file, name) in gained.iter().take(10) {
        println!("  {file}::{name}");
    }
    for (fi, c) in caches.iter().enumerate() {
        if path_str(&c.rel_path) != "extensions/vscode/src/log.ts" {
            continue;
        }
        for (ki, f) in c.funcs.iter().enumerate() {
            if f.name == "write" {
                println!(
                    "\nlog.ts::write  before={} tests, after={} tests",
                    test_callers.get("write").map(|s| s.len()).unwrap_or(0),
                    cov.covering((fi, ki)).len()
                );
            }
        }
    }
}

// `let f = make_fees()` says nothing about `f` until every return type is known; then it is a `Fees`,
// and `f.total()` - inside `assert_eq!` too - covers `Fees::total` and no other `total`
#[test]
fn a_local_bound_to_a_call_is_typed_by_what_the_call_returns() {
    let (_dir, caches) = caches("returns", &[
        ("src/fees.rs", "pub struct Fees;\nimpl Fees {\n    pub fn total(&self) -> u32 { 3 }\n}\npub fn make_fees() -> Fees { Fees }\n"),
        ("src/other.rs", "pub struct Other;\nimpl Other {\n    pub fn total(&self) -> u32 { 4 }\n}\n"),
        ("tests/fees.rs", "use fees::make_fees;\n#[test]\nfn totals() {\n    let f = make_fees();\n    assert_eq!(f.total(), 3);\n}\n"),
    ]);
    let idx = index(&caches);
    let refs: Vec<(&str, Evidence)> = idx
        .covering(def(&caches, "src/fees.rs", "total"))
        .iter()
        .map(|r| (r.site.name.as_str(), r.evidence))
        .collect();
    assert_eq!(refs, [("totals", Evidence::ReceiverType)]);
    assert!(!idx.is_covered(def(&caches, "src/other.rs", "total")));
}

// go's `(value, error)`: the first name holds the value
#[test]
fn a_go_constructor_returning_a_tuple_types_its_first_name() {
    let (_dir, caches) = caches("go_tuple", &[
        ("billing/ledger.go", "package billing\n\ntype Ledger struct{}\n\nfunc Open() (*Ledger, error) { return &Ledger{}, nil }\n\nfunc (l *Ledger) Post(n int) {}\n"),
        ("audit/log.go", "package audit\n\ntype Log struct{}\n\nfunc (g *Log) Post(n int) {}\n"),
        ("billing/ledger_test.go", "package billing\n\nfunc TestPost(t *testing.T) {\n\tl, err := Open()\n\tl.Post(1)\n}\n"),
    ]);
    let idx = index(&caches);
    let refs: Vec<(&str, Evidence)> = idx
        .covering(def(&caches, "billing/ledger.go", "Post"))
        .iter()
        .map(|r| (r.site.name.as_str(), r.evidence))
        .collect();
    assert_eq!(refs, [("TestPost", Evidence::ReceiverType)]);
    assert!(!idx.is_covered(def(&caches, "audit/log.go", "Post")));
}

// An integration test names its crate, not a file: `acme_billing::charge` is whatever the crate's
// `lib.rs` defines or re-exports as `charge`. Another crate's `charge.rs` is not it.
#[test]
fn a_crate_path_reaches_what_the_crate_root_exports() {
    let (_dir, caches) = caches("crates", &[
        ("crates/billing/src/lib.rs", "pub mod charge;\nmod fees;\npub use charge::charge;\n"),
        ("crates/billing/src/charge.rs", "pub fn charge(c: u64) -> u64 { c }\n"),
        (
            "crates/billing/src/fees.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn via_root() {\n        assert_eq!(crate::charge(3), 3);\n    }\n}\n",
        ),
        (
            "crates/billing/tests/api.rs",
            "use acme_billing::charge;\n#[test]\nfn charges() {\n    assert_eq!(charge(1), 1);\n}\n#[test]\nfn charges_qualified() {\n    assert_eq!(acme_billing::charge(2), 2);\n}\n",
        ),
        ("crates/ledger/src/lib.rs", "pub mod charge;\n"),
        ("crates/ledger/src/charge.rs", "pub fn charge(c: u64) -> u64 { c + 1 }\n"),
    ]);
    let projects = vec![
        ("acme-billing".to_string(), "crates/billing".to_string()),
        ("acme-ledger".to_string(), "crates/ledger".to_string()),
    ];
    let idx = build(&caches, &projects, &ContractIndex::default());
    let mut refs: Vec<&str> = idx
        .covering(def(&caches, "crates/billing/src/charge.rs", "charge"))
        .iter()
        .map(|r| r.site.name.as_str())
        .collect();
    refs.sort();
    assert_eq!(refs, ["charges", "charges_qualified", "via_root"]);
    assert!(!idx.is_covered(def(&caches, "crates/ledger/src/charge.rs", "charge")));
    // with no manifests to name the crates, the same calls stay unresolved rather than guessed at
    assert!(!index(&caches).is_covered(def(&caches, "crates/billing/src/charge.rs", "charge")));
}

// A test reaches what the functions it calls call, the nearest covered caller first
#[test]
fn reach_walks_callers_up_to_the_nearest_tested_one() {
    let (_dir, caches) = caches("reach", &[(
        "src/pay.rs",
        "pub fn charge() -> u32 { fee() }\nfn fee() -> u32 { rate() }\nfn rate() -> u32 { 3 }\nfn orphan() -> u32 { rate() }\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn charges() {\n        assert_eq!(super::charge(), 3);\n    }\n}\n",
    )]);
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let cov = index(&caches);
    let reach = |name: &str, max: usize| {
        g.tests_reaching(&cov, def(&caches, "src/pay.rs", name), max).map(|r| {
            let via: Vec<&str> = r.via.iter().map(|&i| g.name(i)).collect();
            let tests: Vec<&str> = r.tests.iter().map(|t| t.site.name.as_str()).collect();
            (r.hops, via.join(","), tests.join(","))
        })
    };
    let charged = |hops: usize| Some((hops, "charge".to_string(), "charges".to_string()));
    assert_eq!(reach("charge", 8), charged(0));
    assert_eq!(reach("fee", 8), charged(1));
    // `orphan` calls it too, but nothing tests `orphan`: the walk goes on past it
    assert_eq!(reach("rate", 8), charged(2));
    assert_eq!(reach("rate", 1), None, "past the hop limit nothing is in reach");
    assert_eq!(reach("orphan", 8), None, "no test calls it or anything that calls it");
}

// C and C++ are one runtime family; Rust and TypeScript are not
#[test]
fn families_bridge_c_and_cpp_only() {
    assert_eq!(Language::C.family(), Language::Cpp.family());
    assert_eq!(Language::JavaScript.family(), Language::TypeScript.family());
    assert_ne!(Language::Rust.family(), Language::TypeScript.family());
    assert_ne!(Language::Go.family(), Language::Rust.family());
}

// `#[cfg]` variants share a name: a call to it may reach either and is known to reach neither. The graph
// holds a maybe-edge to each - never an edge to the first - and the caller's test is one that may cover them.
#[test]
fn a_call_to_a_name_defined_twice_is_a_maybe_edge() {
    let (_dir, caches) = caches("cfg_variants", &[(
        "src/path.rs",
        "#[cfg(unix)]\nfn sep() -> char { '/' }\n#[cfg(windows)]\nfn sep() -> char { ';' }\npub fn join() -> char { sep() }\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn joins() {\n        super::join();\n    }\n}\n",
    )]);
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let cov = index(&caches);
    let seps: Vec<DefId> =
        caches[0].funcs.iter().enumerate().filter(|(_, f)| f.name == "sep").map(|(k, _)| (0, k)).collect();
    assert_eq!(seps.len(), 2);
    let join = g.position(def(&caches, "src/path.rs", "join")).unwrap();
    for d in seps {
        let at = g.position(d).unwrap();
        assert!(g.into[at].is_empty(), "no call is known to reach {d:?}");
        assert_eq!(g.maybe_into[at].iter().copied().collect::<Vec<_>>(), [join]);
        assert!(g.tests_reaching(&cov, d, crate::graph::MAX_HOPS).is_none(), "{d:?} is not known to be tested");
        let maybe: Vec<String> =
            g.uncertain_reaching(&cov, d, crate::graph::MAX_HOPS).maybe.iter().map(|r| r.site.name.clone()).collect();
        assert_eq!(maybe, ["joins"], "{d:?}");
    }
}

// What drew `report -> changes`: `r.changes.iter().map(..)` calls `map` on a value, and only the value's type
// could say which `map` that is. A module that happens to share a word of the receiver (`changes`) is not
// evidence - neither a test of it nor a call-graph edge, certain or maybe.
#[test]
fn a_word_inside_a_value_names_no_module() {
    let (_dir, caches) = caches("a_word_inside_a_value_names_no_module", &[
        ("src/changes.rs", "pub fn map(n: u32) -> u32 { n }\n"),
        (
            "src/report.rs",
            "pub struct Report { pub changes: Vec<u32> }\n\
             pub fn bump(r: &Report) -> Vec<u32> { r.changes.iter().map(|c| c + 1).collect() }\n\
             #[cfg(test)]\nmod tests {\n    #[test]\n    fn bumps() {\n        let r = super::Report { changes: vec![1] };\n        \
             r.changes.iter().map(|c| c + 1).count();\n        super::bump(&r);\n    }\n}\n",
        ),
    ]);
    let cov = index(&caches);
    let map = def(&caches, "src/changes.rs", "map");
    assert!(cov.is_covered(def(&caches, "src/report.rs", "bump")), "the real call still resolves");
    assert!(!cov.is_covered(map), "{:?}", cov.covering(map));
    assert!(cov.maybe(map).is_empty(), "{:?}", cov.maybe(map));
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let at = g.position(map).unwrap();
    assert!(g.into[at].is_empty() && g.maybe_into[at].is_empty(), "nothing calls `changes::map`");
    assert!(g.tests_reaching(&cov, map, crate::graph::MAX_HOPS).is_none());
}

// What drew `insights -> edit`: `Command::new` under `use std::process::Command` is std's, and so is
// `std::process::Command::new` - the project's own `Command::new` shares the name and nothing else. A path
// whose root is bound outside the project, or is no name the project has, reaches nothing in it.
#[test]
fn a_path_from_outside_the_project_reaches_nothing_in_it() {
    let (_dir, caches) = caches("a_path_from_outside_the_project_reaches_nothing_in_it", &[
        ("src/command.rs", "pub struct Command;\nimpl Command {\n    pub fn new(s: &str) -> Command { Command }\n}\n"),
        (
            "src/git.rs",
            "use std::process::Command;\n\
             pub fn head() -> Option<String> {\n    let out = Command::new(\"git\").output().ok()?;\n    \
             String::from_utf8(out.stdout).ok()\n}\n\
             #[cfg(test)]\nmod tests {\n    #[test]\n    fn reads_head() {\n        \
             std::process::Command::new(\"git\").output().ok();\n        super::head();\n    }\n}\n",
        ),
    ]);
    let cov = index(&caches);
    let new = def(&caches, "src/command.rs", "new");
    assert!(cov.is_covered(def(&caches, "src/git.rs", "head")), "the real call still resolves");
    assert!(!cov.is_covered(new), "{:?}", cov.covering(new));
    assert!(cov.maybe(new).is_empty(), "{:?}", cov.maybe(new));
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let at = g.position(new).unwrap();
    assert!(g.into[at].is_empty() && g.maybe_into[at].is_empty(), "nothing in the project calls `Command::new`");
}

// Cargo builds a crate against what its manifest names, and what those name, and nothing else - its tests
// against its dev-dependencies too. A call reaches nothing in a crate its own is not built against, and nothing
// another crate keeps to itself: a `pub(crate)` function is no target from another crate, nor from the crate's
// own integration tests, which are crates of their own. Without the manifests' word nothing is ruled out.
#[test]
fn a_call_reaches_only_crates_its_own_is_built_against_and_what_they_export() {
    let (_dir, caches) = caches("cargo_gate", &[
        ("crates/billing/src/lib.rs", "pub fn charge(c: u64) -> u64 { c }\npub(crate) fn audit(c: u64) -> u64 { c }\n"),
        (
            "crates/billing/tests/api.rs",
            "#[test]\nfn audits() {\n    acme_billing::charge(1);\n    acme_billing::audit(1);\n}\n",
        ),
        ("crates/ledger/src/lib.rs", "pub fn post(c: u64) -> u64 { c }\n"),
        (
            "crates/app/src/lib.rs",
            "pub fn run() -> u64 {\n    acme_billing::charge(1) + acme_billing::audit(2) + acme_ledger::post(3)\n}\n\
             #[cfg(test)]\nmod tests {\n    #[test]\n    fn runs() {\n        acme_ledger::post(4);\n    }\n}\n",
        ),
    ]);
    let projects = vec![
        ("acme-billing".to_string(), "crates/billing".to_string()),
        ("acme-ledger".to_string(), "crates/ledger".to_string()),
        ("acme-app".to_string(), "crates/app".to_string()),
    ];
    let app = CrateDeps {
        normal: ["acme_billing".to_string()].into(),
        dev: ["acme_ledger".to_string()].into(),
        build: BTreeSet::new(),
    };
    let deps: BTreeMap<String, CrateDeps> = [("acme_app".to_string(), app)].into();
    let charge = def(&caches, "crates/billing/src/lib.rs", "charge");
    let audit = def(&caches, "crates/billing/src/lib.rs", "audit");
    let post = def(&caches, "crates/ledger/src/lib.rs", "post");
    let run = def(&caches, "crates/app/src/lib.rs", "run");

    let reach = Reach::of(&caches, &projects).with_deps(&deps);
    let g = crate::graph::build_graph_over(&caches, &ContractIndex::default(), &reach);
    let calls = |to: DefId| g.into[g.position(to).unwrap()].contains(&g.position(run).unwrap());
    assert!(calls(charge), "`run` is built against billing");
    assert!(!calls(audit), "billing's `audit` is billing's own");
    assert!(!calls(post), "ledger is a dev-dependency: `run` is not built against it");
    let cov = build_over(&caches, &ContractIndex::default(), &reach);
    let tests_of = |d: DefId| -> Vec<String> { cov.covering(d).iter().map(|r| r.site.name.clone()).collect() };
    assert_eq!(tests_of(post), ["runs"], "the crate's tests are built against its dev-dependencies");
    assert_eq!(tests_of(charge), ["audits"]);
    assert!(tests_of(audit).is_empty(), "an integration test sees what the library exports and no more");

    // the same tree with no manifest read: nothing is ruled out on a guess
    let open = Reach::of(&caches, &projects);
    let g = crate::graph::build_graph_over(&caches, &ContractIndex::default(), &open);
    assert!(g.into[g.position(post).unwrap()].contains(&g.position(run).unwrap()));
}

mod infer;
