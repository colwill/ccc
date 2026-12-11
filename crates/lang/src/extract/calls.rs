use super::*;

pub(super) fn classify_call(node: Node, ctx: &Ctx) -> Option<RawCall> {
    let callee = callee_node(node)?;
    let kind = resolve_callee(callee, ctx)?;
    Some(RawCall {
        caller: ctx.caller(),
        call_line: pos(callee).0,
        kind,
        in_type: ctx.current_type().map(|(ty, _)| ty),
    })
}

// The node naming what a call invokes: the `function` field in every grammar here, except C#'s
// `new Client()`, where it is the type being constructed.
pub(super) fn callee_node(call: Node) -> Option<Node> {
    call.child_by_field_name("function")
        .or_else(|| call.child_by_field_name("type"))
}

// Any call in loose form: the rightmost identifier as its name, what sits left as its qualifier.
// Unlike [`resolve_callee`] the receiver need not be `self`-like - `changes` wants the superset.
pub(super) fn loose_call(node: Node, ctx: &Ctx) -> Option<CallSite> {
    let callee = callee_node(node)?;
    let (qualifier, name) = loose_name(callee, ctx)?;
    if name.is_empty() {
        return None;
    }
    // Odin nests a qualified call inside the member access rather than the
    // other way round
    let qualifier = qualifier.or_else(|| {
        if ctx.lang != Language::Odin {
            return None;
        }
        let parent = node.parent()?;
        if parent.kind() != "member_expression" {
            return None;
        }
        let q = parent.named_child(0)?;
        (q.id() != node.id()).then(|| oneline(text(q, ctx.src)))
    });
    let on_value = through_value(callee, qualifier.as_deref(), ctx);
    Some(CallSite {
        caller: ctx.caller(),
        line: pos(callee).0,
        name,
        recv_type: receiver_of(callee, ctx),
        on_value,
        qualifier,
        test_ctx: ctx.test_mod_depth > 0,
    })
}

// Is the callee a member of a value rather than a name a path reaches? Rust and C/C++ say so in the grammar:
// `a.b()` and `a->b()` are field accesses, `a::b()` a path. Elsewhere `a.b()` may name a package, a namespace
// or a type as much as a value, so it is a value where the qualifier reads as one - see `value_qualifier`.
fn through_value(callee: Node, qualifier: Option<&str>, ctx: &Ctx) -> bool {
    let Some(q) = qualifier else { return false };
    // `x.collect::<Vec<_>>()` / `foo<T>()`: the generic wraps the callee it applies to
    let mut core = callee;
    while matches!(core.kind(), "generic_function" | "template_function") {
        match core.child_by_field_name("function").or_else(|| core.child_by_field_name("name")) {
            Some(f) => core = f,
            None => break,
        }
    }
    if matches!(ctx.lang, Language::Rust | Language::C | Language::Cpp) {
        return core.kind() == "field_expression";
    }
    value_qualifier(q, ctx)
}

// A qualifier that holds a value, not a path: anything but names joined by `.` or `::` (`make().b()`,
// `xs[0].b()`, `"a".b()`), a name the scope binds (a local, a parameter, a receiver), or a member of the
// caller's own instance (`this.client`). `this` / `self` alone is the caller's own type, read as such.
fn value_qualifier(q: &str, ctx: &Ctx) -> bool {
    let plain = !q.is_empty() && q.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | ':'));
    if !plain {
        return true;
    }
    let mut segs = q.split(['.', ':']).filter(|s| !s.is_empty());
    let root = segs.next().unwrap_or("");
    match root {
        "self" | "this" | "Self" | "cls" => segs.next().is_some(),
        _ => ctx.type_of(root).is_some(),
    }
}

// A value built from a named type: `field` names the type, or the first child
// does where the grammar labels nothing (zig, odin).
pub(super) fn construct_site(node: Node, field: &str, ctx: &Ctx) -> Option<CallSite> {
    let named = if field.is_empty() { node.named_child(0) } else { node.child_by_field_name(field) };
    let ty = constructed_name(named?)?;
    let (qualifier, name) = loose_name(ty, ctx)?;
    if name.is_empty() {
        return None;
    }
    Some(CallSite {
        caller: ctx.caller(),
        line: pos(ty).0,
        name,
        qualifier,
        recv_type: None,
        on_value: false,
        test_ctx: ctx.test_mod_depth > 0,
    })
}

// The name inside a constructed type, through generic arguments and a c `(struct foo){..}` descriptor.
// A slice, map, array or anonymous type names nothing a lookup could ask for.
fn constructed_name(n: Node) -> Option<Node> {
    match n.kind() {
        "generic_type" | "generic_type_with_turbofish" | "type_descriptor" | "struct_specifier" | "union_specifier" => n
            .child_by_field_name("type")
            .or_else(|| n.child_by_field_name("name"))
            .and_then(constructed_name),
        "identifier" | "type_identifier" | "scoped_type_identifier" | "scoped_identifier" | "qualified_identifier"
        | "qualified_type" | "member_expression" | "field_expression" => Some(n),
        _ => None,
    }
}

// record a qualified non-call usage (`Encoding::O200kBase`, `http.StatusOK`) for enum variants and consts.
// Only constant-like names are kept - lowercase field and property accesses would drown the map in noise.
pub(super) fn maybe_use(node: Node, ctx: &mut Ctx) {
    if ctx.import_depth > 0 {
        return;
    }
    if let Some(parent) = node.parent() {
        let role = ctx.kinds.role(parent.kind_id());
        // the callee of a call is already recorded as a call site
        let is_callee = role & CALL != 0
            && parent
                .child_by_field_name("function")
                .is_some_and(|f| f.id() == node.id());
        // nested paths (`a::b::C`) record only at the outermost node
        if is_callee || role & USE != 0 {
            return;
        }
    }
    let Some((qualifier, name)) = loose_name(node, ctx) else {
        return;
    };
    if qualifier.is_none() || name.is_empty() {
        return;
    }
    let constant_like = name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        || is_shouting_snek(&name);
    if !constant_like {
        return;
    }
    ctx.uses.push(CallSite {
        caller: ctx.caller(),
        line: pos(node).0,
        name,
        // a use is a value/type reference, not a call through a receiver
        recv_type: None,
        on_value: false,
        qualifier,
        test_ctx: ctx.test_mod_depth > 0,
    });
}

// Approximate calls in a Rust macro token tree: an identifier followed by a parenthesized tree is a call,
// qualified by the `path::` / `recv.` chain walked back from it; nested trees come from the recursive visit.
pub(super) fn scan_macro_tokens(node: Node, ctx: &mut Ctx) {
    for i in 0..node.child_count() {
        let Some(id) = node.child(i) else { continue };
        if id.kind() != "identifier" {
            continue;
        }
        let Some(next) = node.child(i + 1) else { continue };
        if next.kind() != "token_tree" || !text(next, ctx.src).starts_with('(') {
            continue;
        }
        // walk back over `<ident> ::` / `<ident> .` pairs - `crate`, `self` and `super` are keywords in a
        // token tree, not identifiers, and a path starting at one says where the callee is
        let mut parts: Vec<String> = Vec::new();
        let mut j = i;
        while j >= 2 {
            match (node.child(j - 2), node.child(j - 1)) {
                (Some(q), Some(sep))
                    if matches!(sep.kind(), "::" | ".")
                        && matches!(q.kind(), "identifier" | "crate" | "self" | "super") =>
                {
                    // each name with the separator written after it, so `a.b` stays a field and `a::b` a path
                    if !parts.is_empty() {
                        parts.push(sep.kind().to_string());
                    }
                    parts.push(text(q, ctx.src).to_string());
                    j -= 2;
                }
                _ => break,
            }
        }
        parts.reverse();
        let qualifier = if parts.is_empty() {
            None
        } else {
            Some(parts.concat())
        };
        // a name right after `.` is a method on whatever stands before it - a value, however little of it
        // the walk above could follow (`parse(x).total()` walks back over nothing)
        let on_value = i >= 1 && node.child(i - 1).is_some_and(|sep| sep.kind() == ".");
        ctx.loose_calls.push(CallSite {
            caller: ctx.caller(),
            line: pos(id).0,
            name: oneline(text(id, ctx.src)),
            // the call's place is approximated, its receiver is not: `assert_eq!(fees.total(), 3)` is a call
            // on whatever `fees` is bound to, just as it would be outside the macro
            recv_type: macro_receiver(node, i, ctx),
            on_value,
            qualifier,
            test_ctx: ctx.test_mod_depth > 0,
        });
    }
}

// split a callee expression into (qualifier, rightmost name)
pub(super) fn loose_name(node: Node, ctx: &Ctx) -> Option<(Option<String>, String)> {
    let src = ctx.src;
    let named = |q: Option<Node>, n: Node| {
        Some((q.map(|q| oneline(text(q, src))), oneline(text(n, src))))
    };
    match node.kind() {
        "identifier" | "type_identifier" | "field_identifier" => {
            Some((None, oneline(text(node, src))))
        }
        // rs `a.b` / cpp `a.b` `this->b` / zig `a.b` (`object`/`member`)
        "field_expression" => named(
            node.child_by_field_name("value")
                .or_else(|| node.child_by_field_name("argument"))
                .or_else(|| node.child_by_field_name("object")),
            node.child_by_field_name("field")
                .or_else(|| node.child_by_field_name("member"))?,
        ),
        // rs `a::b` (value position) / `module::Type` (type position)
        "scoped_identifier" | "scoped_type_identifier" => named(
            node.child_by_field_name("path"),
            node.child_by_field_name("name")?,
        ),
        // cpp `geo::square`
        "qualified_identifier" => {
            let name = node.child_by_field_name("name")?;
            // nested qualifiers (`a::b::c`) - recurse on the name side
            if name.kind() == "qualified_identifier" {
                return loose_name(name, ctx);
            }
            named(node.child_by_field_name("scope"), name)
        }
        // py `a.b`
        "attribute" => named(
            node.child_by_field_name("object"),
            node.child_by_field_name("attribute")?,
        ),
        // c# `a.b`
        "member_access_expression" => named(
            node.child_by_field_name("expression"),
            node.child_by_field_name("name")?,
        ),
        // odin `a.b` labels neither side, and nests a qualified call the other
        // way up: `member_expression(a, call_expression(b(...)))`
        "member_expression" if ctx.lang == Language::Odin => {
            let mut cursor = node.walk();
            let kids: Vec<Node> = node.named_children(&mut cursor).collect();
            let (&q, &tail) = (kids.first()?, kids.last()?);
            let name = match tail.kind() {
                "call_expression" => tail.child_by_field_name("function")?,
                _ => tail,
            };
            named(Some(q), name)
        }
        // proto `google.protobuf.Timestamp` is a flat run of identifiers
        "message_or_enum_type" => {
            let mut cursor = node.walk();
            let parts: Vec<Node> = node.named_children(&mut cursor).collect();
            let (&last, head) = parts.split_last()?;
            let qualifier = head
                .iter()
                .map(|n| oneline(text(*n, src)))
                .collect::<Vec<_>>()
                .join(".");
            Some(((!qualifier.is_empty()).then_some(qualifier), oneline(text(last, src))))
        }
        // js/ts `a.b`
        "member_expression" => named(
            node.child_by_field_name("object"),
            node.child_by_field_name("property")?,
        ),
        // go `a.b`
        "selector_expression" => named(
            node.child_by_field_name("operand"),
            node.child_by_field_name("field")?,
        ),
        // go `pkg.Type` in type position - a composite literal's type
        "qualified_type" => named(
            node.child_by_field_name("package"),
            node.child_by_field_name("name")?,
        ),
        // rs `foo::<T>` / cpp `foo<T>`
        "generic_function" | "template_function" => node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("name"))
            .and_then(|f| loose_name(f, ctx)),
        _ => None,
    }
}

// reduce a call target expression to a [`CallKind`]
fn resolve_callee(node: Node, ctx: &Ctx) -> Option<CallKind> {
    let src = ctx.src;
    match node.kind() {
        "identifier" | "type_identifier" => Some(CallKind::Free(oneline(text(node, src)))),
        // rs: `a.b()` / `self.b()`  |  cpp: `a.b()` / `this->b()` (`argument` field)
        "field_expression" => {
            let obj = node
                .child_by_field_name("value")
                .or_else(|| node.child_by_field_name("argument"))
                .or_else(|| node.child_by_field_name("object"))?;
            let field = node
                .child_by_field_name("field")
                .or_else(|| node.child_by_field_name("member"))?;
            self_method(obj, oneline(text(field, src)), ctx)
        }
        // c#: `a.b()` / `this.b()`
        "member_access_expression" => {
            let obj = node.child_by_field_name("expression")?;
            let name = oneline(text(node.child_by_field_name("name")?, src));
            self_method(obj, name, ctx)
        }
        // rs: `a::b()` / `Self::b()`
        "scoped_identifier" => {
            let name = oneline(text(node.child_by_field_name("name")?, src));
            let path = node
                .child_by_field_name("path")
                .map(|n| oneline(text(n, src)));
            if matches!(path.as_deref(), Some("Self" | "self")) {
                ctx.current_type()
                    .map(|(ty, _)| CallKind::Method { ty, name })
            } else {
                None
            }
        }
        // py: `a.b()` / `self.b()`
        "attribute" => {
            let obj = node.child_by_field_name("object")?;
            let name = oneline(text(node.child_by_field_name("attribute")?, src));
            self_method(obj, name, ctx)
        }
        // ts/js: `a.b()` / `this.b()`
        "member_expression" => {
            let obj = node.child_by_field_name("object")?;
            let name = oneline(text(node.child_by_field_name("property")?, src));
            self_method(obj, name, ctx)
        }
        // go: `a.b()` / `recv.b()`
        "selector_expression" => {
            let obj = node.child_by_field_name("operand")?;
            let name = oneline(text(node.child_by_field_name("field")?, src));
            self_method(obj, name, ctx)
        }
        // rs: `foo::<T>()`
        "generic_function" => node
            .child_by_field_name("function")
            .and_then(|f| resolve_callee(f, ctx)),
        _ => None,
    }
}

fn self_method(obj: Node, name: String, ctx: &Ctx) -> Option<CallKind> {
    let (ty, recv) = ctx.current_type()?;
    let recv = recv?;
    if oneline(text(obj, ctx.src)) == recv {
        Some(CallKind::Method { ty, name })
    } else {
        None
    }
}
