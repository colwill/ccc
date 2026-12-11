use super::*;

// a test function's name and whether it, and the calls in it, read as test code
fn tests_in(lang: Language, src: &str) -> Vec<(String, bool)> {
    extract(lang, src).unwrap().funcs.iter().map(|f| (f.name.clone(), f.test_ctx)).collect()
}

fn call_ctx(lang: Language, src: &str, name: &str) -> (String, bool) {
    let ex = extract(lang, src).unwrap();
    let c = ex.calls.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no call to {name}"));
    (c.caller.clone(), c.test_ctx)
}

// a test is known by how its runner collects it, not only by where it sits
#[test]
fn a_rust_test_attribute_marks_a_test_outside_mod_tests() {
    let src = "pub fn charge(c: u64) -> u64 { c }\n\
               #[test]\n\
               fn charges() { assert_eq!(charge(1), 1); }\n\
               #[tokio::test]\n\
               async fn charges_async() { charge(2); }\n\
               #[rstest]\n\
               fn charges_cases() { charge(3); }\n";
    assert_eq!(
        tests_in(Language::Rust, src),
        vec![
            ("charge".to_string(), false),
            ("charges".to_string(), true),
            ("charges_async".to_string(), true),
            ("charges_cases".to_string(), true),
        ]
    );
    assert_eq!(call_ctx(Language::Rust, src, "charge"), ("charges".to_string(), true));
}

#[test]
fn csharp_test_attributes_mark_tests() {
    let src = "public class FeeTests {\n\
               \x20   [Fact]\n\
               \x20   public void Charges() { Billing.Charge(1); }\n\
               \x20   [Theory, InlineData(1)]\n\
               \x20   public void ChargesMany(int n) { Billing.Refund(n); }\n\
               \x20   [TestMethod]\n\
               \x20   public void ChargesMs() { Billing.Void(1); }\n\
               \x20   public void Helper() { Billing.Audit(1); }\n\
               }\n";
    let got = tests_in(Language::CSharp, src);
    assert_eq!(
        got,
        vec![
            ("Charges".to_string(), true),
            ("ChargesMany".to_string(), true),
            ("ChargesMs".to_string(), true),
            ("Helper".to_string(), false),
        ]
    );
    assert!(call_ctx(Language::CSharp, src, "Refund").1);
    assert!(!call_ctx(Language::CSharp, src, "Audit").1);
}

#[test]
fn zig_test_blocks_are_tests_named_as_written() {
    let src = "const std = @import(\"std\");\n\
               pub fn fee() u32 { return 30; }\n\
               test \"charges a fee\" {\n\
               \x20   _ = fee();\n\
               }\n";
    assert_eq!(
        tests_in(Language::Zig, src),
        vec![("fee".to_string(), false), ("test(\"charges a fee\")".to_string(), true)]
    );
    assert_eq!(call_ctx(Language::Zig, src, "fee"), ("test(\"charges a fee\")".to_string(), true));
}

#[test]
fn an_odin_test_attribute_marks_a_test() {
    let src = "package billing\n\
               fee :: proc() -> int { return 30 }\n\
               @(test)\n\
               charges :: proc(t: ^testing.T) {\n\
               \x20   fee()\n\
               }\n";
    assert_eq!(
        tests_in(Language::Odin, src),
        vec![("fee".to_string(), false), ("charges".to_string(), true)]
    );
    assert!(call_ctx(Language::Odin, src, "fee").1);
}

// named the way the runner selects them: gtest by `Suite.Name`, Catch2 by its title
#[test]
fn cpp_test_macros_are_named_as_their_runners_select_them() {
    let gtest = "double fee() { return 30.0; }\n\
                 TEST(Billing, Charges) {\n\
                 \x20 EXPECT_EQ(fee(), 30.0);\n\
                 }\n\
                 TEST_F(LedgerTest, Posts) {\n\
                 \x20 fee();\n\
                 }\n";
    assert_eq!(
        tests_in(Language::Cpp, gtest),
        vec![
            ("fee".to_string(), false),
            ("Billing.Charges".to_string(), true),
            ("LedgerTest.Posts".to_string(), true),
        ]
    );
    let catch2 = "double fee() { return 30.0; }\n\
                  TEST_CASE(\"charges a fee\") {\n\
                  \x20 REQUIRE(fee() == 30.0);\n\
                  }\n";
    assert_eq!(call_ctx(Language::Cpp, catch2, "fee"), ("charges a fee".to_string(), true));
}

// An attribute or decorator is part of the function it heads: an edit to it changes that function
#[test]
fn a_definition_head_includes_its_attributes_and_decorators() {
    let rust = "pub fn a() {}\n\
                #[inline]\n\
                #[must_use]\n\
                pub fn b() -> u32 { 1 }\n";
    let ex = extract(Language::Rust, rust).unwrap();
    let b = ex.funcs.iter().find(|f| f.name == "b").unwrap();
    assert_eq!((b.head_line, b.start_line, b.end_line), (2, 4, 4));
    let a = ex.funcs.iter().find(|f| f.name == "a").unwrap();
    assert_eq!(a.head_line, 1);

    let py = "import functools\n\
              \n\
              @functools.cache\n\
              @staticmethod\n\
              def fee():\n\
              \x20   return 30\n";
    let ex = extract(Language::Python, py).unwrap();
    let fee = ex.funcs.iter().find(|f| f.name == "fee").unwrap();
    assert_eq!(fee.head_line, 3);
    assert!(fee.start_line >= 3 && fee.end_line == 6, "{fee:?}");

    let types = "#[derive(Debug)]\npub struct Fees {\n    n: u32,\n}\n";
    let ex = extract(Language::Rust, types).unwrap();
    let t = ex.types.iter().find(|t| t.name == "Fees").unwrap();
    assert_eq!((t.head_line, t.end_line), (1, 4));
}

// Rust `#[cfg(test)]` code is test code however it is written: a block inside a function, a helper beside the
// tests, a module not called `tests`. `cfg(not(test))` is built outside the tests too.
#[test]
fn rust_cfg_test_code_is_test_code_wherever_it_is() {
    let src = "fn hosted() {\n\
               \x20   #[cfg(test)]\n\
               \x20   {\n\
               \x20       held(1);\n\
               \x20   }\n\
               \x20   #[cfg(not(test))]\n\
               \x20   spawned(2);\n\
               }\n\
               #[cfg(test)]\n\
               fn fixture() -> u32 { made(3) }\n\
               #[cfg(test)]\n\
               mod support {\n\
               \x20   pub fn seeded() -> u32 { grown(4) }\n\
               }\n\
               #[cfg(feature = \"x\")]\n\
               fn shipped() -> u32 { 5 }\n";
    let ex = extract(Language::Rust, src).unwrap();
    let call = |name: &str| ex.calls.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no call to {name}"));
    assert!(call("held").test_ctx, "a #[cfg(test)] block in a plain function");
    assert!(!call("spawned").test_ctx, "cfg(not(test)) is built outside the tests");
    assert!(call("made").test_ctx && call("grown").test_ctx);
    let funcs: Vec<(&str, bool)> = ex.funcs.iter().map(|f| (f.name.as_str(), f.test_ctx)).collect();
    assert_eq!(funcs, [("hosted", false), ("fixture", true), ("seeded", true), ("shipped", false)]);
}
