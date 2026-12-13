use super::*;
use crate::ty::library::OPAQUE;

// The type of the value an expression yields, as far as this file's syntax says: a type written out where the
// expression names one, and otherwise how it follows from definitions the whole map holds - see `TyExpr`.
// `None` where nothing in the syntax says: a value from a closure the file cannot see into, a branch.
pub(super) fn expr_ty(node: Node, ctx: &Ctx) -> Option<TyExpr> {
    expr_ty_at(node, ctx, 0)
}

// A type written in the source, `Self` read as the type being defined and a generic parameter as the bound it is
// declared with - `S` in `impl<S: Store>` is a `Store`
pub(super) fn written(raw: &str, ctx: &Ctx) -> Option<Ty> {
    let t = Ty::parse(raw, ctx.lang)?;
    // `std::process::Command` is the library's, whatever the project calls a type of its own
    let std_path = ctx.lang == Language::Rust
        && ["std::", "core::", "alloc::"].iter().any(|p| raw.trim().trim_start_matches(['&', ' ']).trim_start_matches("mut ").starts_with(p));
    if std_path && !crate::ty::library::knows(ctx.lang.family(), &t.name) {
        return Some(Ty::named(crate::ty::library::OPAQUE));
    }
    Some(settle(t, ctx, 0))
}

fn settle(t: Ty, ctx: &Ctx, depth: usize) -> Ty {
    if depth > 8 {
        return t;
    }
    if t.args.is_empty() {
        if t.name == "Self" {
            if let Some(own) = ctx.current_type().and_then(|(n, _)| Ty::parse(&n, ctx.lang)) {
                return settle(own, ctx, depth + 1);
            }
        }
        if let Some(bound) = ctx.bound_of(&t.name) {
            return bound.clone();
        }
        return t;
    }
    Ty { name: t.name, args: t.args.into_iter().map(|a| settle(a, ctx, depth + 1)).collect() }
}

// literals: a value of the library's own, whose methods are never the project's
const LITERALS: &[&str] = &[
    "string_literal", "raw_string_literal", "char_literal", "integer_literal", "float_literal", "boolean_literal",
    "string", "template_string", "number", "true", "false", "interpreted_string_literal", "rune_literal",
    "int_literal", "imaginary_literal", "integer", "float", "concatenated_string", "verbatim_string_literal",
    "interpolated_string_expression", "character_literal", "real_literal", "number_literal",
];

fn expr_ty_at(node: Node, ctx: &Ctx, depth: usize) -> Option<TyExpr> {
    if depth > 32 {
        return None;
    }
    let sub = |n: Node| expr_ty_at(n, ctx, depth + 1);
    let field = |f: &str| node.child_by_field_name(f);
    let is = |n: Node| written(&oneline(text(n, ctx.src)), ctx).map(TyExpr::Is);
    let kind = node.kind();
    if LITERALS.contains(&kind) {
        return Some(TyExpr::Is(Ty::named(OPAQUE)));
    }
    match kind {
        "parenthesized_expression" | "non_null_expression" | "reference_expression" | "satisfies_expression"
        | "checked_expression" | "postfix_unary_expression" => {
            field("value").or_else(|| field("expression")).or_else(|| node.named_child(0)).and_then(sub)
        }
        "self" | "this" | "this_expression" => own_value(ctx),
        // a function written in place: calling the name it is bound to runs it, not a function of that name
        "closure_expression" | "arrow_function" | "function_expression" | "lambda" | "lambda_expression"
        | "anonymous_method_expression" | "func_literal" => Some(TyExpr::Is(Ty::named("fn"))),
        "identifier" => {
            let name = text(node, ctx.src);
            match name {
                "self" | "this" => own_value(ctx),
                _ => ctx.type_of(name).or_else(|| unit_value(name, ctx)),
            }
        }
        "field_expression" | "member_expression" | "selector_expression" | "attribute" | "member_access_expression" => {
            let (object, name) = member_parts(node, ctx)?;
            Some(through_arrow(node, object, sub(object)?, ctx).field(name))
        }
        "try_expression" | "await_expression" | "await" => Some(sub(node.named_child(0)?)?.payload()),
        // rust `xs[i]`, `xs[a..b]`; go `m[k]`
        "index_expression" => {
            let object = field("operand").or_else(|| node.named_child(0))?;
            let index = field("index").or_else(|| node.named_child(1));
            if index.is_some_and(|i| i.kind() == "range_expression") {
                return sub(object);
            }
            Some(sub(object)?.index())
        }
        "slice_expression" => sub(field("operand")?),
        "subscript_expression" | "element_access_expression" => {
            let object = field("object").or_else(|| field("argument")).or_else(|| field("expression"))?;
            Some(sub(object)?.index())
        }
        // python `xs[0]`, `xs[1:]`
        "subscript" => {
            let object = field("value")?;
            match field("subscript") {
                Some(s) if s.kind() == "slice" => sub(object),
                _ => Some(sub(object)?.index()),
            }
        }
        "unary_expression" | "pointer_expression" => {
            let op = node.child(0).map(|o| text(o, ctx.src)).unwrap_or_default();
            let inner = field("operand").or_else(|| field("argument")).or_else(|| node.named_child(0))?;
            match op {
                // go's `*p` and `&x` name the same value; rust's and c++'s `*p` read through a pointer
                "*" if matches!(ctx.lang, Language::Rust | Language::Cpp | Language::C) => Some(sub(inner)?.deref()),
                "*" | "&" => sub(inner),
                "<-" => Some(sub(inner)?.elem()),
                _ => None,
            }
        }
        "type_cast_expression" | "cast_expression" | "type_assertion_expression" => is(field("type")?),
        "as_expression" => is(field("right").or_else(|| node.named_child(node.named_child_count().checked_sub(1)?))?),
        "type_assertion" => is(node.named_child(0)?.named_child(0)?),
        "struct_expression" => is(field("name")?),
        "composite_literal" | "compound_literal_expression" => is(field("type")?),
        "new_expression" => is(field("constructor").or_else(|| field("type"))?),
        "object_creation_expression" => is(field("type")?),
        "array_expression" | "array" | "list" => Some(TyExpr::Is(Ty::named("[]"))),
        "macro_invocation" => {
            let name = field("macro").map(|m| text(m, ctx.src)).unwrap_or_default();
            match name {
                "format" | "concat" | "stringify" | "include_str" | "env" => Some(TyExpr::Is(Ty::named(OPAQUE))),
                "vec" => Some(TyExpr::Is(Ty::named("Vec"))),
                _ => None,
            }
        }
        "call_expression" | "call" | "invocation_expression" => call_ty(node, ctx, depth),
        _ => None,
    }
}

// the value `self` / `this` holds: the caller's own type
fn own_value(ctx: &Ctx) -> Option<TyExpr> {
    ctx.type_of("self").or_else(|| ctx.type_of("this")).or_else(|| {
        let (name, _) = ctx.current_type()?;
        written(&name, ctx).map(TyExpr::Is)
    })
}

// The value a member expression is read off, and the member's name: `fees` and `total` in `fees.total`. A c#
// `this.store` writes its `this` as a bare keyword.
pub(super) fn member_parts<'a>(node: Node<'a>, ctx: &Ctx) -> Option<(Node<'a>, String)> {
    let f = |name: &str| node.child_by_field_name(name);
    let (object, name) = match node.kind() {
        "field_expression" => (
            f("value").or_else(|| f("argument")).or_else(|| f("object"))?,
            f("field").or_else(|| f("member"))?,
        ),
        "member_expression" if ctx.lang != Language::Odin => (f("object")?, f("property")?),
        "selector_expression" => (f("operand")?, f("field")?),
        "attribute" => (f("object")?, f("attribute")?),
        "member_access_expression" => {
            let object = f("expression").or_else(|| {
                let mut cursor = node.walk();
                let found = node.children(&mut cursor).find(|c| matches!(c.kind(), "this" | "base"));
                found
            })?;
            (object, f("name")?)
        }
        _ => return None,
    };
    Some((object, oneline(text(name, ctx.src))))
}

// A c++ `p->m` reads through the pointer - a smart pointer's own `get()` is not its pointee's - except through
// `this`, which points at the caller's own object
fn through_arrow(member: Node, object: Node, base: TyExpr, ctx: &Ctx) -> TyExpr {
    if !matches!(ctx.lang, Language::Cpp | Language::C) || object.kind() == "this" {
        return base;
    }
    let mut cursor = member.walk();
    let arrow = member.children(&mut cursor).any(|c| c.kind() == "->");
    if arrow {
        base.deref()
    } else {
        base
    }
}

// a generic callee is the function it applies to: `collect::<Vec<_>>`, `make_shared<Fees>`
fn unwrap_generic<'a>(callee: Node<'a>) -> Node<'a> {
    let mut core = callee;
    while matches!(core.kind(), "generic_function" | "template_function" | "generic_name") {
        match core.child_by_field_name("function").or_else(|| core.child_by_field_name("name")) {
            Some(f) if f.id() != core.id() => core = f,
            _ => break,
        }
    }
    core
}

// a call's type arguments, where it is written with some: `collect::<Vec<Fees>>`, `make_shared<Fees>`
fn type_argument<'a>(callee: Node<'a>) -> Option<Node<'a>> {
    let args = callee.child_by_field_name("type_arguments").or_else(|| callee.child_by_field_name("arguments"))?;
    args.named_child(0)
}

// What a call returns, as the syntax says: a method of a typed value, a type built, a function reached by a path
fn call_ty(node: Node, ctx: &Ctx, depth: usize) -> Option<TyExpr> {
    let callee = callee_node(node)?;
    if node.kind() == "object_creation_expression" {
        return written(&oneline(text(callee, ctx.src)), ctx).map(TyExpr::Is);
    }
    let core = unwrap_generic(callee);
    if core.id() != callee.id() {
        if let Some(t) = generic_call(callee, core, ctx) {
            return Some(t);
        }
    }
    if let Some((object, name)) = member_parts(core, ctx) {
        if let Some(recv) = expr_ty_at(object, ctx, depth + 1) {
            return Some(through_arrow(core, object, recv, ctx).method(name));
        }
        // rust and c++ write a member of a value one way only, and nothing typed this one
        if core.kind() == "field_expression" {
            return None;
        }
    }
    path_call(core, node, ctx)
}

// what a call written with its type argument returns: rust's `collect::<Vec<Fees>>()`, `parse::<Fees>()`;
// c++ `make_shared<Fees>()`, `static_cast<Fees*>(p)`
fn generic_call(callee: Node, core: Node, ctx: &Ctx) -> Option<TyExpr> {
    let arg = written(&oneline(text(type_argument(callee)?, ctx.src)), ctx)?;
    let name = match member_parts(core, ctx) {
        Some((_, name)) => name,
        None => crate::syntax::rightmost(text(core, ctx.src)).to_string(),
    };
    let t = match name.as_str() {
        "collect" | "into" | "sum" | "product" | "static_cast" | "dynamic_cast" | "reinterpret_cast" | "const_cast" => arg,
        "parse" | "try_into" => Ty::of("Result", vec![arg]),
        "make_shared" => Ty::of("shared_ptr", vec![arg]),
        "make_unique" => Ty::of("unique_ptr", vec![arg]),
        _ => return None,
    };
    Some(TyExpr::Is(t))
}

// A call through a path: a type built (`Fees::new()`, python's `Fees()`, go's `NewFees()`), go's `make([]Fees, n)`,
// or what the function the path reaches returns
fn path_call(callee: Node, call: Node, ctx: &Ctx) -> Option<TyExpr> {
    let callee_text = oneline(text(callee, ctx.src));
    // `group()` where `group` is a local - a closure, a function passed in: what it returns is its own
    if callee.kind() == "identifier" && ctx.type_of(&callee_text).is_some() {
        return None;
    }
    if ctx.lang == Language::Go && matches!(callee_text.as_str(), "make" | "new") {
        let args = call.child_by_field_name("arguments")?;
        return written(&oneline(text(args.named_child(0)?, ctx.src)), ctx).map(TyExpr::Is);
    }
    if let Some(t) = constructed_type(&oneline(text(call, ctx.src)), ctx.lang) {
        // `std::process::Command::new()` builds the library's type, which `written` tells by its path
        let std_path = ["std::", "core::", "alloc::"].iter().any(|p| callee_text.starts_with(p));
        let t = if std_path { format!("std::{t}") } else { t };
        return written(&t, ctx).map(TyExpr::Is);
    }
    // `Self::build()` is the type being defined's own
    let path = match callee_text.strip_prefix("Self::") {
        Some(rest) => {
            let (own, _) = ctx.current_type()?;
            format!("{}::{rest}", normalize_type(&own))
        }
        None => callee_text,
    };
    let plain = !path.is_empty() && path.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$'));
    plain.then_some(TyExpr::Returned(path))
}

// A rust unit struct written as a value - `let m = Mem;` - where the name is a type this file defines or imports
// by name. Any other capitalised word may be a variant brought in by a glob, whose type is its enum's.
fn unit_value(name: &str, ctx: &Ctx) -> Option<TyExpr> {
    let typeish = name.starts_with(|c: char| c.is_ascii_uppercase()) && name.chars().any(|c| c.is_ascii_lowercase());
    if ctx.lang != Language::Rust || !typeish || matches!(name, "None" | "Some" | "Ok" | "Err") {
        return None;
    }
    let known = ctx.types.iter().any(|t| t.name == name) || ctx.imports.iter().any(|i| i.names.iter().any(|n| n == name));
    known.then(|| TyExpr::Is(Ty::named(name)))
}

// What a call is made on: the value before the dot (`self.store` in `self.store.get()`), or the type a path goes
// through where this file defines it (`Client::new`)
pub(super) fn receiver_of(callee: Node, ctx: &Ctx) -> Option<TyExpr> {
    let core = unwrap_generic(callee);
    if let Some((object, _)) = member_parts(core, ctx) {
        return expr_ty(object, ctx)
            .map(|t| through_arrow(core, object, t, ctx))
            .or_else(|| path_type(&oneline(text(object, ctx.src)), ctx));
    }
    if matches!(core.kind(), "scoped_identifier" | "qualified_identifier") {
        let path = core.child_by_field_name("path").or_else(|| core.child_by_field_name("scope"))?;
        return path_type(&oneline(text(path, ctx.src)), ctx);
    }
    None
}

// A path that names a type: `Self`, or one this file defines (`Fees.create()`, `Ledger::open()`)
pub(super) fn path_type(path: &str, ctx: &Ctx) -> Option<TyExpr> {
    let q = path.trim();
    if q == "Self" {
        return own_value(ctx);
    }
    let last = crate::syntax::rightmost(q);
    let looks_like_type = last.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    (looks_like_type && ctx.types.iter().any(|t| t.name == last)).then(|| TyExpr::Is(Ty::named(last)))
}

// The receiver of a call a rust macro's token tree holds, read back from the called name: `fees.total()` in
// `assert_eq!(fees.total(), 3)`, `make().total()`, `self.store.get(1)` - one step per `.name` or `.name(..)`
pub(super) fn macro_receiver(tree: Node, called: usize, ctx: &Ctx) -> Option<TyExpr> {
    let child = |i: usize| tree.child(i);
    let mut steps: Vec<(String, bool)> = Vec::new();
    let mut j = called;
    // `Fees::new()` / `Self::make()`: a path's type, where the file says what it is
    if j >= 2 && child(j - 1)?.kind() == "::" {
        let q = child(j - 2)?;
        return path_type(text(q, ctx.src), ctx);
    }
    while j >= 2 && child(j - 1)?.kind() == "." {
        let prev = child(j - 2)?;
        match prev.kind() {
            "identifier" | "self" => {
                steps.push((text(prev, ctx.src).to_string(), false));
                j -= 2;
            }
            "token_tree" if text(prev, ctx.src).starts_with('(') && j >= 3 => {
                let name = child(j - 3)?;
                if name.kind() != "identifier" {
                    return None;
                }
                steps.push((text(name, ctx.src).to_string(), true));
                j -= 3;
            }
            _ => return None,
        }
    }
    steps.reverse();
    let ((root, root_called), rest) = steps.split_first()?;
    // a root after `::` is a path's: `billing::make().total()`
    let pathed = j >= 1 && child(j - 1).is_some_and(|c| c.kind() == "::");
    let mut t = match (root.as_str(), root_called) {
        _ if pathed => return None,
        (_, true) => TyExpr::Returned(root.clone()),
        ("self", false) => own_value(ctx)?,
        (name, false) => ctx.type_of(name)?,
    };
    for (name, called) in rest {
        t = if *called { t.method(name.as_str()) } else { t.field(name.as_str()) };
    }
    Some(t)
}
