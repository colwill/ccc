use super::*;

// extract a function definition; returns `None` for anonymous functions we
// cannot name
pub(super) fn extract_func(node: Node, ctx: &Ctx) -> Option<Func> {
    let (name, name_node) = func_name(node, ctx)?;
    let (line, col) = pos(name_node);
    let ret = func_return(node, ctx);
    let comment = preceding_comment(node, ctx);
    // the body's outline - what is inside it `measure` counts on the walk's way through
    let metrics = FuncMetrics {
        body_lines: node.end_position().row - node.start_position().row + 1,
        params: count_params(node, ctx),
        ..FuncMetrics::default()
    };
    let owner = func_owner(node, ctx).map(|(t, _)| owner_name(&t, ctx.lang));
    let visibility = visibility(node, &name, owner.is_some(), ctx);
    let param_types = param_pairs(node, ctx)
        .into_iter()
        .filter_map(|(_, t)| t)
        .map(|t| normalize_type(&t))
        .filter(|t| !t.is_empty())
        .collect();
    // a go method: what it takes and hands back decides which interfaces its type satisfies
    let sig = (ctx.lang == Language::Go && node.kind() == "method_declaration")
        .then(|| super::supers::go_sig(node, &super::supers::receiver_params(node, ctx), ctx))
        .flatten();
    Some(Func {
        line,
        col,
        name,
        ret,
        comment,
        // whole-definition span (covers multi-line signatures and the body)
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        head_line: head_line(node, ctx),
        test_ctx: ctx.test_mod_depth > 0,
        // set by the walk, which reads the language's test marks before it gets here
        test: false,
        visibility,
        owner,
        param_types,
        metrics,
        is_async: writes_payload_of_async(node, ctx),
        sig,
    })
}

// The type a method is defined on, by the name a call through it addresses: `impl Summary for Vec<Fee>` is
// `Vec`'s, and a C# extension `this List<Fee>` is `List`'s - not `Fee`'s, as a use of the type reads it
pub(super) fn owner_name(raw: &str, lang: Language) -> String {
    crate::ty::Ty::parse(raw, lang)
        .map(|t| t.name)
        .filter(|n| !n.is_empty() && !matches!(n.as_str(), "[]" | "()" | "fn"))
        .unwrap_or_else(|| normalize_type(raw))
}

// An `async fn` / `async def`, whose written return type is what awaiting the call gives - not what the call
// itself hands back
fn writes_payload_of_async(node: Node, ctx: &Ctx) -> bool {
    if !matches!(ctx.lang, Language::Rust | Language::Python) {
        return false;
    }
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|c| {
        c.kind() == "async" || (c.kind() == "function_modifiers" && text(c, ctx.src).split_whitespace().any(|w| w == "async"))
    });
    found
}

// How far the definition can be named from, as it says itself - see `Visibility`. Only what it shows for
// certain narrows it: a rust function without a bare `pub` (one in a trait, or an impl of one, is as visible as
// the trait), a go name that is not capitalised, a C or C++ `static` function no class holds.
fn visibility(node: Node, name: &str, method: bool, ctx: &Ctx) -> Visibility {
    match ctx.lang {
        Language::Rust => {
            let block = node.parent().filter(|p| p.kind() == "declaration_list").and_then(|p| p.parent());
            let of_trait = block.is_some_and(|b| {
                b.kind() == "trait_item" || (b.kind() == "impl_item" && b.child_by_field_name("trait").is_some())
            });
            let public = first_child_of_kind(node, "visibility_modifier").is_some_and(|v| text(v, ctx.src).trim() == "pub");
            if of_trait || public {
                Visibility::Open
            } else {
                Visibility::Crate
            }
        }
        Language::Go if !name.starts_with(char::is_uppercase) => Visibility::Package,
        Language::C | Language::Cpp if !method && ctx.current_type().is_none() => {
            let mut cursor = node.walk();
            let local = node
                .children(&mut cursor)
                .any(|c| c.kind() == "storage_class_specifier" && text(c, ctx.src).trim() == "static");
            if local {
                Visibility::File
            } else {
                Visibility::Open
            }
        }
        _ => Visibility::Open,
    }
}

// (parameter name, declared type) for each parameter of a definition. Either side may be absent:
// an unannotated JS parameter has no type, a C++ `void f(int)` has no name.
pub(super) fn param_pairs(node: Node, ctx: &Ctx) -> Vec<(Option<String>, Option<String>)> {
    // an rpc takes exactly one unnamed request message
    if ctx.lang == Language::Proto {
        return proto_rpc_types(node, ctx).0.map(|t| (None, Some(t))).into_iter().collect();
    }
    let Some(list) = param_list(node, ctx) else { return Vec::new() };
    let mut out = Vec::new();
    let mut cursor = list.walk();
    for p in list.named_children(&mut cursor) {
        if p.kind().contains("comment") {
            continue;
        }
        let name = p
            .child_by_field_name("pattern")
            .or_else(|| p.child_by_field_name("name"))
            .or_else(|| p.child_by_field_name("declarator"))
            .map(|n| oneline(text(n, ctx.src)))
            // a bare identifier parameter (go `x` in `x, y int`, js `x`)
            .or_else(|| (p.kind() == "identifier").then(|| oneline(text(p, ctx.src))))
            // python `fees: Fees` labels only its type; the name is the identifier beside it
            .or_else(|| {
                (p.kind() == "typed_parameter")
                    .then(|| first_child_of_kind(p, "identifier"))
                    .flatten()
                    .map(|n| oneline(text(n, ctx.src)))
            })
            // odin labels neither side: `spec: string` is an identifier child
            // and a type child
            .or_else(|| {
                (ctx.lang == Language::Odin)
                    .then(|| first_child_of_kind(p, "identifier"))
                    .flatten()
                    .map(|n| oneline(text(n, ctx.src)))
            });
        let ty = p
            .child_by_field_name("type")
            .map(|n| oneline(text(n, ctx.src)))
            // rust/ts self-parameters name their own type via the impl scope
            .or_else(|| {
                p.kind().contains("self").then(|| {
                    ctx.current_type().map(|(t, _)| t).unwrap_or_default()
                })
            })
            .or_else(|| {
                (ctx.lang == Language::Odin)
                    .then(|| first_child_of_kind(p, "type"))
                    .flatten()
                    .map(|n| oneline(text(n, ctx.src)))
            });
        let name = name.map(|n| {
            // `&self` / `mut x` / `*p` reduce to the bound identifier
            n.trim_start_matches(['&', '*', ' '])
                .trim_start_matches("mut ")
                .trim()
                .to_string()
        });
        out.push((name.filter(|n| !n.is_empty()), ty.filter(|t| !t.is_empty())));
    }
    out
}

fn count_params(node: Node, ctx: &Ctx) -> usize {
    if ctx.lang == Language::Proto {
        return usize::from(proto_rpc_types(node, ctx).0.is_some());
    }
    // `self`/`this` receivers are parameters of the call, not the API
    param_list(node, ctx).map_or(0, |n| {
        n.named_children(&mut n.walk())
            .filter(|c| !c.kind().contains("self"))
            .count()
    })
}

// The node holding a definition's parameters: the `parameters` field where the grammar has one, else
// the first list in source order - a go method's results list must not be read as its parameters.
fn param_list<'a>(node: Node<'a>, ctx: &Ctx) -> Option<Node<'a>> {
    let kinds = ctx.lang.param_list_kinds();
    if let Some(n) = node.child_by_field_name("parameters").filter(|n| kinds.contains(&n.kind())) {
        return Some(n);
    }
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if kinds.contains(&n.kind()) {
            return Some(n);
        }
        let mut c = n.walk();
        let children: Vec<Node> = n.children(&mut c).collect();
        stack.extend(children.into_iter().rev());
    }
    None
}

fn func_name<'a>(node: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    // C and C++ have no `name` field: the name is buried in the declarator
    // chain, behind any pointer/array/parenthesised layers the return type put
    // there.
    if matches!(ctx.lang, Language::Cpp | Language::C) {
        // a gtest or boost registration is named the way its runner selects it
        return cpp_test_macro(node, ctx).or_else(|| cpp_func_name(node, ctx));
    }
    // a zig `test "title" {}` block has a title, not a name
    if ctx.lang == Language::Zig {
        if let Some(named) = zig_test_name(node, ctx) {
            return Some(named);
        }
    }
    if let Some(n) = node.child_by_field_name("name") {
        return Some((oneline(text(n, ctx.src)), n));
    }
    // `rpc Charge(...)` names itself through an `rpc_name` wrapper
    if ctx.lang == Language::Proto {
        let n = first_child_of_kind(node, "rpc_name")?;
        return Some((oneline(text(n, ctx.src)), n));
    }
    // odin declares by binding a name to a procedure literal
    if ctx.lang == Language::Odin {
        if let Some(n) = first_child_of_kind(node, "identifier") {
            return Some((oneline(text(n, ctx.src)), n));
        }
    }
    // lambda function expression bound to a variable declarator
    if matches!(node.kind(), "arrow_function" | "function_expression") {
        let parent = node.parent()?;
        if parent.kind() == "variable_declarator" {
            if let Some(n) = parent.child_by_field_name("name") {
                return Some((oneline(text(n, ctx.src)), n));
            }
        }
    }
    None
}

// jest/mocha/vitest-style registrars: `test("name", () => {...})`. Suffixed
// forms (`it.only`, `test.each`, `describe.skip`) match on the head segment.
pub(crate) const BDD_REGISTRARS: &[&str] = &[
    "test", "it", "describe", "suite", "context", "specify", "bench",
];

// Label for an anonymous callback passed to a BDD registrar: `test("charge", () => {..})` -> `test("charge")`.
// They are the only test functions JS/TS suites have; unnamed, every call in them would land on `<top>`.
pub(super) fn bdd_test_label(node: Node, kind: &str, ctx: &Ctx) -> Option<String> {
    if !matches!(
        ctx.lang,
        Language::JavaScript | Language::TypeScript | Language::Tsx
    ) || !matches!(kind, "arrow_function" | "function_expression")
    {
        return None;
    }
    // the callback must be an argument of a call, not a bound variable
    let args = node.parent()?;
    if args.kind() != "arguments" {
        return None;
    }
    let call = args.parent()?;
    if call.kind() != "call_expression" {
        return None;
    }
    let callee = text(call.child_by_field_name("function")?, ctx.src);
    let head = callee
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|s| !s.is_empty())?;
    if !BDD_REGISTRARS.contains(&head) {
        return None;
    }
    // the title is the first string-ish argument
    let mut cursor = args.walk();
    let title = args.children(&mut cursor).find_map(|c| {
        matches!(c.kind(), "string" | "template_string")
            .then(|| oneline(text(c, ctx.src)))
            .map(|t| t.trim_matches(['"', '\'', '`']).to_string())
    })?;
    if title.is_empty() {
        return None;
    }
    Some(format!("{head}(\"{title}\")"))
}

// C++ `function_definition` name: descend the declarator chain to the `function_declarator`,
// then read its name (identifier / field / qualified / operator / destructor).
fn cpp_func_name<'a>(node: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    let decl = cpp_function_declarator(node)?;
    cpp_declarator_name(decl.child_by_field_name("declarator")?, ctx)
}

// Resolve the various shapes a C++ declarator name can take to a display name
// and the node to anchor its line/column on.
fn cpp_declarator_name<'a>(node: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    match node.kind() {
        "identifier" | "field_identifier" | "type_identifier" | "operator_name"
        | "destructor_name" => Some((oneline(text(node, ctx.src)), node)),
        // `Class::method` -> use the trailing name; the scope is the owner
        "qualified_identifier" => {
            cpp_declarator_name(node.child_by_field_name("name")?, ctx)
        }
        // `foo<T>` templated definition
        "template_function" | "template_type" => {
            cpp_declarator_name(node.child_by_field_name("name")?, ctx)
        }
        _ => None,
    }
}

fn func_return(node: Node, ctx: &Ctx) -> Option<String> {
    if ctx.lang == Language::Proto {
        return proto_rpc_types(node, ctx).1;
    }
    // odin wraps the signature in a `procedure` node
    if ctx.lang == Language::Odin {
        let proc = first_child_of_kind(node, "procedure")?;
        let t = first_child_of_kind(proc, "type")?;
        let t = oneline(text(t, ctx.src));
        return (!t.is_empty()).then_some(t);
    }
    let field = ctx.lang.return_field()?;
    let n = node.child_by_field_name(field)?;
    let mut t = oneline(text(n, ctx.src));
    // typeScript return type node is a postfix `type_annotation` (`: T`)
    if let Some(stripped) = t.strip_prefix(':') {
        t = stripped.trim().to_string();
    }
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

// (request, response) of an rpc. Neither side is a labelled field, so they
// are told apart by order: `rpc Watch(stream Req) returns (stream Resp)`
fn proto_rpc_types(node: Node, ctx: &Ctx) -> (Option<String>, Option<String>) {
    if node.kind() != "rpc" {
        return (None, None);
    }
    let mut cursor = node.walk();
    let mut types = node
        .children(&mut cursor)
        .filter(|c| c.kind() == "message_or_enum_type")
        .map(|c| oneline(text(c, ctx.src)));
    (types.next(), types.next())
}

// nearest comment immediately preceding a function definition, used as its
// one-line inline/doc comment
fn preceding_comment(node: Node, ctx: &Ctx) -> Option<String> {
    let is_comment = |n: &Node| ctx.lang.comment_kinds().contains(&n.kind());

    // Climb out of anything wrapping the definition - a TS `export`, a python
    // decorated definition - because the comment is a sibling of the wrapper,
    // not of the definition inside it.
    let mut anchor = node;
    while let Some(parent) = anchor.parent() {
        if !ctx.lang.doc_wrapper_kinds().contains(&parent.kind()) {
            break;
        }
        anchor = parent;
    }
    // Then step back over any annotations written between the two: a Rust
    // `#[inline]`, a python `@staticmethod`, a C# `[Obsolete]`.
    let mut cur = anchor.prev_sibling()?;
    while ctx.lang.annotation_kinds().contains(&cur.kind()) {
        cur = cur.prev_sibling()?;
    }
    if !is_comment(&cur) {
        return None;
    }
    // must be directly above the definition, or above the annotations leading
    // to it (allow the line right before)
    if anchor
        .start_position()
        .row
        .saturating_sub(cur.end_position().row)
        > 1
        && !ctx.lang.annotation_kinds().is_empty()
        && cur.end_position().row + 1 < anchor.start_position().row
    {
        // the gap is only acceptable when annotations fill it
        let filled = {
            let mut n = cur.next_sibling();
            let mut ok = true;
            while let Some(x) = n {
                if x.id() == anchor.id() {
                    break;
                }
                if !ctx.lang.annotation_kinds().contains(&x.kind()) {
                    ok = false;
                    break;
                }
                n = x.next_sibling();
            }
            ok
        };
        if !filled {
            return None;
        }
    }
    // doc comments are often a run of single-line comments (`///` in Rust)
    // walk to the topmost adjacent one so we use the summary line
    while let Some(prev) = cur.prev_sibling() {
        if is_comment(&prev)
            && cur
                .start_position()
                .row
                .saturating_sub(prev.end_position().row)
                <= 1
        {
            cur = prev;
        } else {
            break;
        }
    }
    let body = strip_comment(text(cur, ctx.src));
    // use the first non-empty line (the conventional summary)
    let line = body.lines().find(|l| !l.trim().is_empty())?;
    let one = oneline(line);
    if one.is_empty() {
        None
    } else {
        Some(truncate(&one, 100))
    }
}
