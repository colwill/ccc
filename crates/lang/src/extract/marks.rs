use super::*;
use crate::conventions::{cpp_test_name, CATCH_TEST_MACROS, CSHARP_TEST_ATTRS, RUST_TEST_ATTRS};

// How a language marks a test on the definition itself rather than by its name or file - an
// attribute (`#[test]`, `[Fact]`, `@(test)`), a block of its own (zig `test "adds" {}`) or a
// registration macro (gtest `TEST(Billing, Charges)`) - and the lines such marks add to a definition.

// Does the language mark this definition as a test?
pub(super) fn marked_test(node: Node, kind: &str, ctx: &Ctx) -> bool {
    match ctx.lang {
        Language::Rust => kind == "function_item" && rust_test_attr(node, ctx),
        Language::CSharp => kind == "method_declaration" && csharp_test_attr(node, ctx),
        Language::Odin => kind == "procedure_declaration" && odin_test_attr(node, ctx),
        Language::Zig => kind == "test_declaration",
        Language::Cpp => kind == "function_definition" && cpp_test_macro(node, ctx).is_some(),
        _ => false,
    }
}

// `#[test]`, `#[tokio::test(..)]`, `#[rstest]` above the function, comments allowed between
fn rust_test_attr(func: Node, ctx: &Ctx) -> bool {
    let mut at = func.prev_sibling();
    while let Some(node) = at {
        match node.kind() {
            "attribute_item" => {
                let path = node
                    .named_child(0)
                    .and_then(|a| a.named_child(0))
                    .map(|p| text(p, ctx.src))
                    .unwrap_or_default();
                if RUST_TEST_ATTRS.contains(&path.rsplit("::").next().unwrap_or_default()) {
                    return true;
                }
            }
            "line_comment" | "block_comment" => {}
            _ => return false,
        }
        at = node.prev_sibling();
    }
    false
}

// Rust code `#[cfg(test)]` compiles into its crate's tests alone - a block, a statement, a function, a module of
// any name - so it is test code however it is written. `cfg(not(test))` and `cfg(any(test, ..))` are compiled
// outside the tests too, and are not.
pub(super) fn rust_cfg_test(node: Node, ctx: &Ctx) -> bool {
    let mut at = node.prev_sibling();
    while let Some(n) = at {
        match n.kind() {
            "attribute_item" => {
                let attr: String = text(n, ctx.src).chars().filter(|c| !c.is_whitespace()).collect();
                if attr == "#[cfg(test)]" {
                    return true;
                }
            }
            "line_comment" | "block_comment" => {}
            _ => return false,
        }
        at = n.prev_sibling();
    }
    false
}

// `[Fact]`, `[TestMethod]`, `[NUnit.Framework.TestAttribute]` - a method's attribute lists are its own children
fn csharp_test_attr(method: Node, ctx: &Ctx) -> bool {
    let mut cursor = method.walk();
    let lists: Vec<Node> = method
        .children(&mut cursor)
        .filter(|c| c.kind() == "attribute_list")
        .collect();
    lists.into_iter().any(|list| {
        let mut cursor = list.walk();
        let found = list
            .named_children(&mut cursor)
            .filter(|a| a.kind() == "attribute")
            .any(|a| {
                let name = a.child_by_field_name("name").map(|n| text(n, ctx.src)).unwrap_or_default();
                let last = name.rsplit(['.', ':']).next().unwrap_or_default();
                let last = last.split('<').next().unwrap_or_default().trim();
                CSHARP_TEST_ATTRS.contains(&last.strip_suffix("Attribute").unwrap_or(last))
            });
        found
    })
}

// `@(test) adds :: proc(t: ^testing.T) {..}` - the attributes hang off the declaration
fn odin_test_attr(decl: Node, ctx: &Ctx) -> bool {
    let Some(attrs) = first_child_of_kind(decl, "attributes") else {
        return false;
    };
    text(attrs, ctx.src)
        .split(['@', '(', ')', ','])
        .any(|part| part.split('=').next().unwrap_or_default().trim() == "test")
}

// gtest `TEST(Billing, Charges) { .. }` or boost `BOOST_AUTO_TEST_CASE(charges) { .. }` parses as a
// function named after the macro; the test is named the way its runner selects it, `Billing.Charges`
pub(super) fn cpp_test_macro<'a>(func: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    let decl = cpp_function_declarator(func)?;
    let id = decl
        .child_by_field_name("declarator")
        .filter(|d| d.kind() == "identifier")?;
    let params = decl.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    let args: Vec<String> = params
        .named_children(&mut cursor)
        .map(|p| oneline(text(p, ctx.src)))
        .collect();
    cpp_test_name(text(id, ctx.src), &args).map(|name| (name, id))
}

// The block after a catch2 or doctest registration - `TEST_CASE("prices round", "[billing]") { .. }`
// parses as a call and then a block, so the block is the test, named by its title as `ctest` lists it.
pub(super) fn catch_test_label(node: Node, kind: &str, ctx: &Ctx) -> Option<String> {
    if ctx.lang != Language::Cpp || kind != "compound_statement" || ctx.in_function() {
        return None;
    }
    let prev = node.prev_named_sibling()?;
    let call = if prev.kind() == "expression_statement" {
        prev.named_child(0)?
    } else {
        prev
    };
    if call.kind() != "call_expression" {
        return None;
    }
    let function = call
        .child_by_field_name("function")
        .filter(|f| f.kind() == "identifier")?;
    if !CATCH_TEST_MACROS.contains(&text(function, ctx.src)) {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let title = args
        .named_children(&mut cursor)
        .find(|a| a.kind() == "string_literal")?;
    let title = oneline(text(title, ctx.src)).trim_matches('"').to_string();
    (!title.is_empty()).then_some(title)
}

// A registered test's lines: from its registration - `it("charges", ..)`, `TEST_CASE("charges")` - to the
// end of its body, so an edit to the title is an edit to the test as much as one inside it
pub(super) fn label_span(name: &str, body: Node, registration: Option<Node>) -> Label {
    let start = registration.map_or(pos(body).0, |r| pos(r).0.min(pos(body).0));
    Label { name: name.to_string(), start_line: start, end_line: last_line(body) }
}

// A zig `test "adds two numbers" { .. }` block, named the way a BDD suite's test is -
// `test("adds two numbers")` - so the one naming rule reads it as a test
pub(super) fn zig_test_name<'a>(node: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    if node.kind() != "test_declaration" {
        return None;
    }
    // `test "title" {}`, or `test decl_name {}` testing a declaration
    let label = first_child_of_kind(node, "string").or_else(|| first_child_of_kind(node, "identifier"));
    let title = label
        .map(|l| oneline(text(l, ctx.src)).trim_matches('"').to_string())
        .unwrap_or_default();
    Some((format!("test(\"{title}\")"), label.unwrap_or(node)))
}

// The first line of a definition counting the marks written on it - a python decorator, a rust
// attribute, a TS decorator - so a change to `@staticmethod` or `#[inline]` is a change to it.
pub(super) fn head_line(node: Node, ctx: &Ctx) -> usize {
    let mut anchor = node;
    while let Some(parent) = anchor
        .parent()
        .filter(|p| ctx.lang.doc_wrapper_kinds().contains(&p.kind()))
    {
        anchor = parent;
    }
    while let Some(prev) = anchor
        .prev_sibling()
        .filter(|p| ctx.lang.annotation_kinds().contains(&p.kind()))
    {
        anchor = prev;
    }
    anchor.start_position().row.min(node.start_position().row) + 1
}
