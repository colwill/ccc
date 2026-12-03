use super::*;

#[test]
fn an_unqualified_call_means_a_sibling_method_only_where_the_language_says_so() {
    // C++, C# and Zig look in the enclosing type before the file
    let cases: &[(Language, &str)] = &[
        (
            Language::Cpp,
            "struct C {\n\
             \x20   int settle(int a) { return a; }\n\
             \x20   int charge(int a) { return settle(a); }\n\
             };\n",
        ),
        (
            Language::CSharp,
            "class C {\n\
             \x20   int Settle(int a) { return a; }\n\
             \x20   int Charge(int a) { return Settle(a); }\n\
             }\n",
        ),
    ];
    for (lang, src) in cases {
        let ex = extract(*lang, src).unwrap();
        assert!(
            ex.refs.iter().any(|r| r.target_name.eq_ignore_ascii_case("settle")),
            "{}: a sibling method call resolved to nothing", lang.as_str()
        );
    }
    // Rust needs `self.` or `Self::`, so a bare name is the free function
    // even when an identically named method is in scope
    let rust = "fn settle(a: u8) -> u8 { a }\n\
                struct C;\n\
                impl C {\n\
                \x20   fn settle(&self, a: u8) -> u8 { a + 1 }\n\
                \x20   fn charge(&self, a: u8) -> u8 { settle(a) }\n\
                }\n";
    let ex = extract(Language::Rust, rust).unwrap();
    let r = ex.refs.iter().find(|r| r.caller == "charge").expect("no ref from `charge`");
    assert_eq!(r.target_line, 1, "rust must reach the free `settle`, not the method");
}

#[test]
fn rust_qualified_usages_are_captured() {
    let src = "use other::Thing;\n\
               pub enum Encoding { O200kBase, Cl100kBase }\n\
               fn parse(s: &str) -> Option<Encoding> {\n\
                   match s { \"o200k\" => Some(Encoding::O200kBase), _ => None }\n\
               }\n\
               fn label(e: Encoding) -> &'static str {\n\
                   match e { Encoding::O200kBase => \"o200k\", _ => \"other\" }\n\
               }\n\
               fn build() -> String { tiktoken::o200k_base() }\n";
    let ex = extract(Language::Rust, src).unwrap();

    // variant used as a value (call argument) and as a match pattern
    let uses: Vec<_> = ex.uses.iter().filter(|u| u.name == "O200kBase").collect();
    assert_eq!(uses.len(), 2);
    assert!(uses
        .iter()
        .all(|u| u.qualifier.as_deref() == Some("Encoding")));
    assert!(uses.iter().any(|u| u.caller == "parse"));
    assert!(uses.iter().any(|u| u.caller == "label"));
    // imports are not usages
    assert!(!ex.uses.iter().any(|u| u.name == "Thing"));
    // a qualified callee stays a call, and lowercase names are not uses
    assert!(!ex.uses.iter().any(|u| u.name == "o200k_base"));
    assert!(ex
        .calls
        .iter()
        .any(|c| c.name == "o200k_base" && c.qualifier.as_deref() == Some("tiktoken")));
    // the variant declarations are const-like definitions typed by enum
    assert!(ex
        .consts
        .iter()
        .any(|c| c.name == "O200kBase" && c.ty.as_deref() == Some("Encoding")));
    assert!(ex
        .consts
        .iter()
        .any(|c| c.name == "Cl100kBase" && c.ty.as_deref() == Some("Encoding")));
}

// jest/vitest tests are anonymous callbacks; their string label becomes the
// caller so `changes` can report which test exercises a function
#[test]
fn bdd_callbacks_name_and_flag_their_scope() {
    let src = "import { charge } from \"./pay\";\n\
               describe(\"pay\", () => {\n\
                 it(\"charges a fee\", () => { expect(charge(1)).toBe(31); });\n\
               });\n\
               const total = charge(2);\n\
               run(() => { charge(3); });\n";
    let ex = extract(Language::JavaScript, src).unwrap();
    let site = |line: usize| {
        ex.calls
            .iter()
            .find(|c| c.name == "charge" && c.line == line)
            .unwrap_or_else(|| panic!("no charge call on line {line}"))
    };
    let inner = site(3);
    assert_eq!(inner.caller, "it(\"charges a fee\")");
    assert!(inner.test_ctx);
    // outside any suite, nothing changes
    assert_eq!(site(5).caller, TOP_LEVEL);
    assert!(!site(5).test_ctx);
    // a non-test callback stays anonymous
    assert_eq!(site(6).caller, TOP_LEVEL);
    assert!(!site(6).test_ctx);
}

#[test]
fn qualified_call_does_not_bind_to_local_name() {
    // A method call `x.parse()` must NOT resolve to the free `fn parse`
    // just because the names match; only the bare `parse()` should.
    let src = "fn parse() -> i32 { 0 }\n\
               fn run(x: String) {\n\
                   let _ = x.parse();\n\
                   let _ = parse();\n\
               }\n";
    let ex = extract(Language::Rust, src).unwrap();
    let hits: Vec<_> = ex
        .refs
        .iter()
        .filter(|r| r.caller == "run" && r.target_name == "parse")
        .collect();
    // exactly one edge: the bare `parse()`, not `x.parse()`
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].call_line, 4);
}

#[test]
fn self_method_calls_resolve_by_type() {
    // `self.helper()` resolves to the method on the same type; a same-named
    // free function is a distinct target.
    let src = "struct S;\n\
               impl S {\n\
                   fn helper(&self) -> i32 { 1 }\n\
                   fn run(&self) -> i32 { self.helper() }\n\
               }\n\
               fn helper() {}\n";
    let ex = extract(Language::Rust, src).unwrap();
    assert!(ex.refs.iter().any(|r| r.caller == "run"
        && r.target_name == "helper"
        && r.target_ret.as_deref() == Some("i32")));
}

#[test]
fn rust_macro_calls_and_test_mod_are_loose_calls() {
    let src = "pub fn charge(c: u64) -> u64 { c }\n\
               #[cfg(test)]\n\
               mod tests {\n\
                   #[test]\n\
                   fn works() { assert_eq!(billing::charge(1), 1); }\n\
               }\n";
    let ex = extract(Language::Rust, src).unwrap();
    // the call inside assert_eq! is captured, with its path qualifier,
    // and flagged as test context via the enclosing `mod tests`
    let call = ex
        .calls
        .iter()
        .find(|c| c.name == "charge")
        .expect("macro-wrapped call captured");
    assert_eq!(call.qualifier.as_deref(), Some("billing"));
    assert!(call.test_ctx);
    // the test fn itself carries test_ctx; the top-level fn does not
    assert!(ex.funcs.iter().any(|f| f.name == "works" && f.test_ctx));
    assert!(ex.funcs.iter().any(|f| f.name == "charge" && !f.test_ctx));
}

#[test]
fn cpp_out_of_line_method_and_self_call() {
    // `Circle::area` is defined outside the class body; it must be named
    // `area`, attributed to `Circle`, and `this->scaled()` must resolve to
    // the same class's method.
    let src = "class Circle {\n\
               public:\n\
                   double area();\n\
                   double twice() { return this->scaled(2.0); }\n\
               private:\n\
                   double scaled(double k) { return k; }\n\
               };\n\
               double Circle::area() { return this->scaled(1.0); }\n";
    let ex = extract(Language::Cpp, src).unwrap();

    // out-of-line definition is named by its trailing identifier, not qualified
    assert!(ex.funcs.iter().any(|f| f.name == "area"));
    // in-body `this->scaled()` resolves to the private method
    assert!(ex
        .refs
        .iter()
        .any(|r| r.caller == "twice" && r.target_name == "scaled"));
    // `this->scaled()` in the OUT-OF-LINE body resolves via the qualified
    // owner scope pushed for `Circle::area`.
    assert!(ex
        .refs
        .iter()
        .any(|r| r.caller == "area" && r.target_name == "scaled"));
}

// A type built rather than called - a struct literal, a `new` - is a site of its own, qualifier and all.
// A slice or map literal builds no named type, so it names nothing to find.
#[test]
fn constructions_are_sites_in_every_language() {
    // a language, a source, and the (name, qualifier) of each construction in it
    type Case<'a> = (Language, &'a str, &'a [(&'a str, Option<&'a str>)]);
    let cases: &[Case] = &[
        (
            Language::Rust,
            "fn f() { let a = Foo { x: 1 }; let b = m::Bar { y: 2 }; let c = Baz::<u8> { z: 3 }; }",
            &[("Foo", None), ("Bar", Some("m")), ("Baz", None)],
        ),
        (
            Language::Go,
            "package p\nfunc f() { a := Foo{X: 1}; b := pkg.Bar{}; c := &Baz{}; d := []int{1} }",
            &[("Foo", None), ("Bar", Some("pkg")), ("Baz", None)],
        ),
        (Language::C, "void f() { struct foo b = (struct foo){1, 2}; }", &[("foo", None)]),
        (
            Language::Cpp,
            "void f() { auto a = new Foo(1); auto b = Bar{1, 2}; auto c = ns::Baz{}; }",
            &[("Foo", None), ("Bar", None), ("Baz", Some("ns"))],
        ),
        (
            Language::JavaScript,
            "function f() { const a = new Foo(1); const b = new ns.Bar(); }",
            &[("Foo", None), ("Bar", Some("ns"))],
        ),
        (Language::TypeScript, "function f() { const a = new Foo<number>(1); }", &[("Foo", None)]),
        (
            Language::Zig,
            "fn f() void { const a = Foo{ .x = 1 }; const b = pkg.Bar{}; }",
            &[("Foo", None), ("Bar", Some("pkg"))],
        ),
        (Language::Odin, "package p\nf :: proc() { a := Foo{x = 1} }", &[("Foo", None)]),
    ];
    for (lang, src, want) in cases {
        let ex = extract_with(*lang, src, true).unwrap();
        // sites sort by line then name, and each sample is one line
        let mut got: Vec<(&str, Option<&str>)> =
            ex.constructs.iter().map(|c| (c.name.as_str(), c.qualifier.as_deref())).collect();
        let mut want = want.to_vec();
        got.sort();
        want.sort();
        assert_eq!(got, want, "{}", lang.as_str());
        assert!(ex.constructs.iter().all(|c| c.caller == "f"), "{}: {:?}", lang.as_str(), ex.constructs);
    }
}

// A name the file defines twice - `#[cfg]` variants, overloads - is a call to one of them that the source
// cannot settle: a ref to each, marked as one it may reach, and never the first standing in for both
#[test]
fn a_call_to_a_name_defined_twice_names_each_as_one_it_may_reach() {
    let src = "#[cfg(unix)]\n\
               fn sep() -> char { '/' }\n\
               #[cfg(windows)]\n\
               fn sep() -> char { ';' }\n\
               fn join() -> char { sep() }\n\
               fn once() -> char { join() }\n";
    let ex = extract(Language::Rust, src).unwrap();
    let to_sep: Vec<(usize, bool)> =
        ex.refs.iter().filter(|r| r.target_name == "sep").map(|r| (r.target_line, r.ambiguous)).collect();
    assert_eq!(to_sep, [(2, true), (4, true)]);
    // a name defined once is the call's target, as it always was
    let to_join: Vec<(usize, bool)> =
        ex.refs.iter().filter(|r| r.target_name == "join").map(|r| (r.target_line, r.ambiguous)).collect();
    assert_eq!(to_join, [(5, false)]);
}

// the language's own test mark is kept on the definition; a helper in the same test module has none
#[test]
fn a_marked_test_is_told_apart_from_a_helper_beside_it() {
    let src = "#[cfg(test)]\n\
               mod tests {\n\
               \x20   fn sample() -> u8 { 1 }\n\
               \x20   #[test]\n\
               \x20   fn parses() { sample(); }\n\
               }\n";
    let ex = extract(Language::Rust, src).unwrap();
    let marks: Vec<(&str, bool, bool)> = ex.funcs.iter().map(|f| (f.name.as_str(), f.test, f.test_ctx)).collect();
    assert_eq!(marks, [("sample", false, true), ("parses", true, true)]);
}

// A test registered by title has no definition, so an edit inside it lands in none: its lines are kept
// instead, from the registration to the closing brace, nested suites included
#[test]
fn a_registered_test_keeps_the_lines_it_spans() {
    let src = "describe(\"billing\", () => {\n\
               \x20 const client = make();\n\
               \x20 it(\"charges\", () => {\n\
               \x20   expect(charge(client)).toBe(1);\n\
               \x20 });\n\
               });\n\
               test(\n\
               \x20 \"refunds\",\n\
               \x20 () => { refund(); },\n\
               );\n";
    let ex = extract(Language::TypeScript, src).unwrap();
    let spans: Vec<(&str, usize, usize)> =
        ex.labels.iter().map(|l| (l.name.as_str(), l.start_line, l.end_line)).collect();
    assert_eq!(
        spans,
        [("describe(\"billing\")", 1, 6), ("it(\"charges\")", 3, 5), ("test(\"refunds\")", 7, 9)]
    );
    // catch2 registers the block after its macro - a title on a line of its own still belongs to it
    let src = "TEST_CASE(\"prices round\", \"[billing]\")\n{\n    REQUIRE(round(1.5) == 2);\n}\n";
    let ex = extract(Language::Cpp, src).unwrap();
    let spans: Vec<(&str, usize, usize)> =
        ex.labels.iter().map(|l| (l.name.as_str(), l.start_line, l.end_line)).collect();
    assert_eq!(spans, [("prices round", 1, 4)]);
}
