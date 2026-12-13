use super::*;

// What names a construct binds, and to what - each a `TyExpr` read off the syntax: a declared type, or what the
// initialiser, the collection looped over, the value matched yields. A binding nothing types is not made: a call
// on that name is then on a value whose type is unknown, which is not the same as one from outside the project.

pub(super) type Binding = (String, TyExpr);

// A statement's bindings - `let`, `:=`, `var`, a declarator - which take effect once it is done: the initialiser
// is read with the names as they stood before it (`let x = x.unwrap()`).
pub(super) fn declared(node: Node, ctx: &Ctx) -> Vec<Binding> {
    let mut out = Vec::new();
    let field = |f: &str| node.child_by_field_name(f);
    match (ctx.lang, node.kind()) {
        // a rust or go struct's fields are reached through a value, never by name alone
        (lang, "field_declaration") if !lang.implicit_member_scope() => {}
        (Language::CSharp, "variable_declaration") => csharp_declarators(node, ctx, &mut out),
        (Language::Rust, "let_declaration") => {
            let ty = field("type").and_then(|t| declared_type(t, ctx)).or_else(|| field("value").and_then(|v| expr_ty(v, ctx)));
            if let (Some(pattern), Some(ty)) = (field("pattern"), ty) {
                bind_pattern(pattern, ty, ctx, &mut out);
            }
        }
        (Language::Go, "short_var_declaration") => {
            let names = list(field("left"));
            let values = list(field("right"));
            pair_up(&names, &values, None, ctx, &mut out);
        }
        (Language::Go, "var_spec" | "const_spec") => {
            let mut cursor = node.walk();
            let names: Vec<Node> = node.children_by_field_name("name", &mut cursor).collect();
            let values = list(field("value"));
            let declared = field("type").and_then(|t| declared_type(t, ctx));
            pair_up(&names, &values, declared, ctx, &mut out);
        }
        (Language::Cpp | Language::C, "declaration" | "field_declaration") => {
            let declared = field("type").and_then(|t| declared_type(t, ctx));
            let mut cursor = node.walk();
            for d in node.children_by_field_name("declarator", &mut cursor) {
                let (name, value) = match d.kind() {
                    "init_declarator" => (d.child_by_field_name("declarator"), d.child_by_field_name("value")),
                    _ => (Some(d), None),
                };
                let Some(name) = name.and_then(declarator_name) else { continue };
                let ty = declared.clone().or_else(|| value.and_then(|v| expr_ty(v, ctx)));
                if let Some(ty) = ty {
                    out.push((oneline(text(name, ctx.src)), ty));
                }
            }
        }
        (Language::Python, "assignment") => {
            let Some(left) = field("left") else { return out };
            let ty = field("type").and_then(|t| declared_type(t, ctx)).or_else(|| field("right").and_then(|v| expr_ty(v, ctx)));
            if let Some(ty) = ty {
                bind_pattern(left, ty, ctx, &mut out);
            }
        }
        (Language::JavaScript | Language::TypeScript | Language::Tsx, "variable_declarator") => {
            let ty = field("type").and_then(|t| declared_type(t, ctx)).or_else(|| field("value").and_then(|v| expr_ty(v, ctx)));
            if let (Some(name), Some(ty)) = (field("name"), ty) {
                bind_pattern(name, ty, ctx, &mut out);
            }
        }
        _ => text_declared(node, ctx, &mut out),
    }
    out
}

// a type annotation, unless it asks the initialiser for the type (`var`, `auto`)
fn declared_type(t: Node, ctx: &Ctx) -> Option<TyExpr> {
    let raw = oneline(text(t, ctx.src));
    if raw.is_empty() || is_inferred(&raw) {
        return None;
    }
    written(&raw, ctx).map(TyExpr::Is)
}

// the items of a go expression list, or the one expression
fn list(n: Option<Node>) -> Vec<Node> {
    let Some(n) = n else { return Vec::new() };
    if n.kind() != "expression_list" {
        return vec![n];
    }
    let mut cursor = n.walk();
    let items: Vec<Node> = n.named_children(&mut cursor).collect();
    items
}

// Go's `a, b := x, y` binds each to its own; `f, err := open()` takes several values from one, the first of them
// the value - what a call's results, `m[k]`, `x.(T)` and `<-ch` all put first
fn pair_up(names: &[Node], values: &[Node], declared: Option<TyExpr>, ctx: &Ctx, out: &mut Vec<Binding>) {
    for (i, name) in names.iter().enumerate() {
        let ty = match (&declared, values.len()) {
            (Some(t), _) => Some(t.clone()),
            (None, n) if n == names.len() => expr_ty(values[i], ctx),
            (None, 1) if i == 0 => expr_ty(values[0], ctx),
            _ => None,
        };
        if let Some(ty) = ty {
            let name = oneline(text(*name, ctx.src));
            if name != "_" {
                out.push((name, ty));
            }
        }
    }
}

// the name a c or c++ declarator binds, through `*`, `&` and array layers
fn declarator_name(d: Node) -> Option<Node> {
    match d.kind() {
        "identifier" | "field_identifier" => Some(d),
        "pointer_declarator" | "reference_declarator" | "array_declarator" => {
            d.child_by_field_name("declarator").or_else(|| d.named_child(0)).and_then(declarator_name)
        }
        _ => None,
    }
}

// `Fees a = new(), b;` / `var f = new Fees();` - one declared type for every declarator, and `var` read off each
// declarator's own initialiser
fn csharp_declarators(node: Node, ctx: &Ctx, out: &mut Vec<Binding>) {
    let declared = node.child_by_field_name("type").and_then(|t| declared_type(t, ctx));
    let mut cursor = node.walk();
    let declarators: Vec<Node> = node.named_children(&mut cursor).filter(|d| d.kind() == "variable_declarator").collect();
    for d in declarators {
        let Some(name) = d.child_by_field_name("name") else { continue };
        let ty = declared.clone().or_else(|| {
            let mut cursor = d.walk();
            let value = d.named_children(&mut cursor).find(|c| {
                c.id() != name.id() && !matches!(c.kind(), "bracketed_argument_list" | "tuple_pattern")
            });
            value.and_then(|v| expr_ty(v, ctx))
        });
        if let Some(ty) = ty {
            out.push((oneline(text(name, ctx.src)), ty));
        }
    }
}

// Any other grammar's declaration, read off its text: a name, a declared type or a constructor-ish initialiser
// (zig `var f: Fees = ..`, `const l = Ledger{}`)
fn text_declared(node: Node, ctx: &Ctx, out: &mut Vec<Binding>) {
    let name_of = |n: Node| oneline(text(n, ctx.src));
    let declared = node.child_by_field_name("type").and_then(|t| declared_type(t, ctx));
    let ty = declared.or_else(|| {
        let value = node.child_by_field_name("value").or_else(|| node.child_by_field_name("right"))?;
        expr_ty(value, ctx)
            .or_else(|| constructed_type(&name_of(value), ctx.lang).and_then(|t| written(&t, ctx)).map(TyExpr::Is))
    });
    let Some(ty) = ty else { return };
    let mut names = Vec::new();
    for f in ["pattern", "name", "left"] {
        if let Some(n) = node.child_by_field_name(f) {
            names.push(name_of(n));
        }
    }
    if names.is_empty() {
        if let Some(n) = first_child_of_kind(node, "identifier") {
            names.push(name_of(n));
        }
    }
    for name in names {
        let name = name.trim_start_matches(['&', '*', ' ']).trim();
        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            out.push((name.to_string(), ty.clone()));
        }
    }
}

// What a pattern binds out of a value of type `ty`: `x` the whole of it, `(a, b)` its items in turn, `Some(x)` /
// `Ok(x)` what it carries. A pattern naming an enum's own variant says nothing a lookup could use.
pub(super) fn bind_pattern(pat: Node, ty: TyExpr, ctx: &Ctx, out: &mut Vec<Binding>) {
    match pat.kind() {
        "identifier" => out.push((oneline(text(pat, ctx.src)), ty)),
        "mut_pattern" | "reference_pattern" | "ref_pattern" | "parenthesized_pattern" | "match_pattern"
        | "captured_pattern" => {
            if let Some(inner) = pat.named_child(0) {
                bind_pattern(inner, ty, ctx, out);
            }
        }
        "tuple_pattern" | "pattern_list" | "tuple" | "array_pattern" | "structured_binding_declarator" => {
            let mut cursor = pat.walk();
            let items: Vec<Node> = pat.named_children(&mut cursor).collect();
            for (i, item) in items.into_iter().enumerate() {
                bind_pattern(item, ty.clone().field(i.to_string()), ctx, out);
            }
        }
        "tuple_struct_pattern" => {
            let head = pat.child_by_field_name("type").map(|t| text(t, ctx.src)).unwrap_or_default();
            let mut cursor = pat.walk();
            let items: Vec<Node> = pat.named_children(&mut cursor).skip(1).collect();
            if let ([one], "Some" | "Ok") = (&items[..], crate::syntax::rightmost(head)) {
                bind_pattern(*one, ty.payload(), ctx, out);
            }
        }
        _ => {}
    }
}

// Bindings a construct makes for its own body alone - a loop's variable, an `if let`'s pattern, a match arm's,
// a closure's parameters - and the child they hold in, or `None` for all of its children
pub(super) struct Scoped {
    pub body: Option<usize>,
    pub binds: Vec<Binding>,
}

pub(super) fn scoped(node: Node, ctx: &Ctx) -> Option<Scoped> {
    let field = |f: &str| node.child_by_field_name(f);
    let mut binds = Vec::new();
    let mut body = None;
    match (ctx.lang, node.kind()) {
        (Language::Rust, "for_expression") => {
            let ty = expr_ty(field("value")?, ctx)?.elem();
            bind_pattern(field("pattern")?, ty, ctx, &mut binds);
            body = field("body");
        }
        (Language::Rust, "if_expression" | "while_expression") => {
            let condition = field("condition")?;
            for c in let_conditions(condition) {
                if let (Some(p), Some(v)) = (c.child_by_field_name("pattern"), c.child_by_field_name("value")) {
                    if let Some(ty) = expr_ty(v, ctx) {
                        bind_pattern(p, ty, ctx, &mut binds);
                    }
                }
            }
            body = field("consequence").or_else(|| field("body"));
        }
        (Language::Rust, "match_arm") => {
            let matched = node.parent()?.parent()?.child_by_field_name("value")?;
            bind_pattern(field("pattern")?, expr_ty(matched, ctx)?, ctx, &mut binds);
        }
        (Language::Rust, "closure_expression") => {
            let params = field("parameters")?;
            let mut cursor = params.walk();
            let items: Vec<Node> = params.named_children(&mut cursor).collect();
            for (i, p) in items.into_iter().enumerate() {
                let (pattern, ty) = match p.kind() {
                    "parameter" => (p.child_by_field_name("pattern")?, p.child_by_field_name("type")),
                    _ => (p, None),
                };
                let ty = ty.and_then(|t| declared_type(t, ctx)).or_else(|| fed_item(node, i, ctx));
                if let Some(ty) = ty {
                    bind_pattern(pattern, ty, ctx, &mut binds);
                }
            }
        }
        (Language::Go, "for_statement") => {
            let range = first_child_of_kind(node, "range_clause")?;
            let names = list(range.child_by_field_name("left"));
            // `for i, x := range xs` - the second is what `xs[i]` is; the first alone is an index or a key
            if let [_, value] = &names[..] {
                let ty = expr_ty(range.child_by_field_name("right")?, ctx)?.index();
                binds.push((oneline(text(*value, ctx.src)), ty));
            }
            body = field("body");
        }
        (Language::Go, "type_case") => {
            let alias = list(node.parent()?.child_by_field_name("alias"));
            let mut cursor = node.walk();
            let types: Vec<Node> = node.children_by_field_name("type", &mut cursor).collect();
            if let ([name], [ty]) = (&alias[..], &types[..]) {
                binds.push((oneline(text(*name, ctx.src)), declared_type(*ty, ctx)?));
            }
        }
        (Language::Go, "func_literal") => {
            for (name, ty) in param_pairs(node, ctx) {
                if let (Some(name), Some(ty)) = (name, ty.and_then(|t| written(&t, ctx))) {
                    binds.push((name, TyExpr::Is(ty)));
                }
            }
        }
        (Language::JavaScript | Language::TypeScript | Language::Tsx, "for_in_statement") => {
            let mut cursor = node.walk();
            let of = node.children(&mut cursor).any(|c| c.kind() == "of");
            if !of {
                return None;
            }
            let ty = expr_ty(field("right")?, ctx)?.elem();
            bind_pattern(field("left")?, ty, ctx, &mut binds);
            body = field("body");
        }
        (Language::JavaScript | Language::TypeScript | Language::Tsx, "arrow_function" | "function_expression") => {
            let params: Vec<Node> = match field("parameter") {
                Some(one) => vec![one],
                None => {
                    let list = field("parameters")?;
                    let mut cursor = list.walk();
                    let items: Vec<Node> = list.named_children(&mut cursor).collect();
                    items
                }
            };
            for (i, p) in params.into_iter().enumerate() {
                let (pattern, typed) = match p.kind() {
                    "required_parameter" | "optional_parameter" => (p.child_by_field_name("pattern")?, p.child_by_field_name("type")),
                    _ => (p, None),
                };
                // a typed parameter is bound with the signature
                if typed.is_some() {
                    continue;
                }
                if let Some(ty) = fed_item(node, i, ctx) {
                    bind_pattern(pattern, ty, ctx, &mut binds);
                }
            }
        }
        (Language::CSharp, "foreach_statement") => {
            let ty = field("type").and_then(|t| declared_type(t, ctx)).or_else(|| Some(expr_ty(field("right")?, ctx)?.elem()))?;
            bind_pattern(field("left")?, ty, ctx, &mut binds);
            body = field("body");
        }
        (Language::CSharp, "lambda_expression") => {
            let params = field("parameters")?;
            let items: Vec<Node> = match params.kind() {
                "implicit_parameter" => vec![params],
                _ => {
                    let mut cursor = params.walk();
                    let items: Vec<Node> = params.named_children(&mut cursor).collect();
                    items
                }
            };
            for (i, p) in items.into_iter().enumerate() {
                let name = match p.kind() {
                    "implicit_parameter" | "identifier" => p,
                    _ => p.child_by_field_name("name")?,
                };
                let ty = p.child_by_field_name("type").and_then(|t| declared_type(t, ctx)).or_else(|| fed_item(node, i, ctx));
                if let Some(ty) = ty {
                    binds.push((oneline(text(name, ctx.src)), ty));
                }
            }
        }
        (Language::Cpp | Language::C, "for_range_loop") => {
            let ty = field("type").and_then(|t| declared_type(t, ctx)).or_else(|| Some(expr_ty(field("right")?, ctx)?.elem()))?;
            let mut d = field("declarator")?;
            while d.kind() == "reference_declarator" || d.kind() == "pointer_declarator" {
                d = d.child_by_field_name("declarator").or_else(|| d.named_child(0))?;
            }
            bind_pattern(d, ty, ctx, &mut binds);
            body = field("body");
        }
        (Language::Python, "for_statement") => {
            let ty = expr_ty(field("right")?, ctx)?.elem();
            bind_pattern(field("left")?, ty, ctx, &mut binds);
            body = field("body");
        }
        _ => return None,
    }
    (!binds.is_empty()).then(|| Scoped { body: body.map(|b| b.id()), binds })
}

// `let` conditions of a rust `if` / `while`: one, or each of a `let` chain's
fn let_conditions(condition: Node) -> Vec<Node> {
    match condition.kind() {
        "let_condition" => vec![condition],
        "let_chain" => {
            let mut cursor = condition.walk();
            let items: Vec<Node> = condition.named_children(&mut cursor).filter(|c| c.kind() == "let_condition").collect();
            items
        }
        _ => Vec::new(),
    }
}

// What a closure's `i`th parameter is handed where the closure is an argument to a method of a collection,
// iterator, option or promise the library says feeds it that collection's items: `xs.iter().map(|x| ..)`,
// `xs.forEach(x => ..)`, `xs.Where(x => ..)`
fn fed_item(closure: Node, i: usize, ctx: &Ctx) -> Option<TyExpr> {
    let mut at = closure.parent()?;
    // c# wraps each argument in an `argument`
    if at.kind() == "argument" {
        at = at.parent()?;
    }
    if !matches!(at.kind(), "arguments" | "argument_list") {
        return None;
    }
    let call = at.parent()?;
    let callee = callee_node(call)?;
    let (object, method) = member_parts(callee, ctx)?;
    if !crate::ty::library::item_params(ctx.lang.family(), &method).contains(&i) {
        return None;
    }
    Some(expr_ty(object, ctx)?.elem())
}

// Bind a definition's parameters, its receiver and `self`, each to the type it is declared with - a generic one
// to the bound it is declared with
pub(super) fn bind_signature(node: Node, ctx: &mut Ctx) {
    let bounds = generic_bounds(node, ctx);
    if let Some(frame) = ctx.type_env.last_mut() {
        frame.bounds.extend(bounds);
    }
    for (name, ty) in param_pairs(node, ctx) {
        if let (Some(name), Some(ty)) = (name, ty.and_then(|t| written(&t, ctx))) {
            ctx.bind(name, TyExpr::Is(ty));
        }
    }
    // go carries the receiver outside the parameter list; rust/c++/ts reach their own type through `self`/`this`
    if let Some((ty, recv)) = func_owner(node, ctx) {
        let Some(own) = written(&ty, ctx) else { return };
        if let Some(recv) = recv {
            ctx.bind(recv, TyExpr::Is(own.clone()));
        }
        ctx.bind("self".into(), TyExpr::Is(own.clone()));
        ctx.bind("this".into(), TyExpr::Is(own));
    }
}

// traits a bound names that say nothing about which methods a value has beyond the library's
const MARKERS: &[&str] = &[
    "Send", "Sync", "Sized", "Unpin", "Copy", "Clone", "Debug", "Default", "PartialEq", "Eq", "Hash", "Ord",
    "PartialOrd", "Display", "Serialize", "Deserialize", "DeserializeOwned", "any", "comparable",
];

// Each generic parameter of a definition - and of the rust `impl` holding it - with the type its bound names:
// `S` of `impl<S: Store>`, `T` of `fn f<T>(..) where T: Ledger`, `T extends Store` in typescript
fn generic_bounds(node: Node, ctx: &Ctx) -> Vec<(String, Ty)> {
    let mut holders = vec![node];
    if ctx.lang == Language::Rust {
        if let Some(block) = node.parent().filter(|p| p.kind() == "declaration_list").and_then(|p| p.parent()) {
            holders.push(block);
        }
    }
    let mut out = Vec::new();
    for h in holders {
        let mut cursor = h.walk();
        let kids: Vec<Node> = h.children(&mut cursor).collect();
        for c in kids {
            match c.kind() {
                "type_parameters" | "type_parameter_list" => {
                    let mut cursor = c.walk();
                    let params: Vec<Node> = c.named_children(&mut cursor).collect();
                    for p in params {
                        let name = p.child_by_field_name("name").or_else(|| p.child_by_field_name("left"));
                        let bound = p
                            .child_by_field_name("bounds")
                            .or_else(|| p.child_by_field_name("constraint"))
                            .or_else(|| p.child_by_field_name("type"));
                        if let (Some(name), Some(bound)) = (name, bound.and_then(|b| first_bound(b, ctx))) {
                            out.push((oneline(text(name, ctx.src)), bound));
                        }
                    }
                }
                "where_clause" => {
                    let mut cursor = c.walk();
                    let preds: Vec<Node> = c.named_children(&mut cursor).collect();
                    for p in preds {
                        let left = p.child_by_field_name("left");
                        let bound = p.child_by_field_name("bounds").and_then(|b| first_bound(b, ctx));
                        if let (Some(left), Some(bound)) = (left, bound) {
                            out.push((oneline(text(left, ctx.src)), bound));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

// the first bound that says which methods a value has, else the first there is
fn first_bound(bounds: Node, ctx: &Ctx) -> Option<Ty> {
    let mut cursor = bounds.walk();
    let mut items: Vec<Node> = bounds.named_children(&mut cursor).collect();
    // a typescript `extends Store` constraint and a go `type_constraint` wrap the type
    if items.is_empty() || matches!(bounds.kind(), "constraint" | "type_constraint") {
        items = if items.is_empty() { vec![bounds] } else { items };
    }
    let typed: Vec<Ty> = items
        .into_iter()
        .filter(|n| !matches!(n.kind(), "lifetime" | "removed_trait_bound"))
        .filter_map(|n| Ty::parse(&oneline(text(n, ctx.src)), ctx.lang))
        .collect();
    typed.iter().find(|t| !MARKERS.contains(&t.name.as_str())).or(typed.first()).cloned()
}

// The parameters a type definition is declared with, its fields, and what an alias stands for
pub(super) fn type_shape(node: Node, ctx: &Ctx) -> (Vec<String>, Vec<FieldDef>, Option<Ty>) {
    let mut params = Vec::new();
    // rust and typescript `type_parameters`, go and c# `type_parameter_list`, a c++ template's parameters
    let lists = [Some(node), node.parent().filter(|p| p.kind() == "template_declaration")]
        .into_iter()
        .flatten()
        .flat_map(|h| {
            let mut cursor = h.walk();
            let kids: Vec<Node> = h
                .children(&mut cursor)
                .filter(|c| matches!(c.kind(), "type_parameters" | "type_parameter_list" | "template_parameter_list"))
                .collect();
            kids
        });
    for l in lists {
        let mut cursor = l.walk();
        let items: Vec<Node> = l.named_children(&mut cursor).collect();
        for p in items {
            let mut c = p.walk();
            let mut names: Vec<Node> = p.children_by_field_name("name", &mut c).collect();
            if names.is_empty() {
                names.extend(first_child_of_kind(p, "type_identifier").or_else(|| first_child_of_kind(p, "identifier")));
            }
            for n in names {
                let name = oneline(text(n, ctx.src));
                // a lifetime is no type
                if !name.starts_with('\'') && !params.contains(&name) {
                    params.push(name);
                }
            }
        }
    }
    let alias_of = match (ctx.lang, node.kind()) {
        (Language::Rust, "type_item") | (Language::Cpp, "alias_declaration") => node.child_by_field_name("type"),
        (Language::TypeScript | Language::Tsx, "type_alias_declaration") => node.child_by_field_name("value"),
        (Language::Go, "type_alias") => node.child_by_field_name("type"),
        _ => None,
    }
    .and_then(|t| Ty::parse(&oneline(text(t, ctx.src)), ctx.lang));
    (params, fields_of(node, ctx), alias_of)
}

// a field declared with a type, or - where the language declares none - assigned a value
fn field_def(name: Node, ty: Option<Node>, value: Option<Node>, ctx: &Ctx) -> Option<FieldDef> {
    let ty = ty
        .and_then(|t| Ty::parse(&oneline(text(t, ctx.src)), ctx.lang))
        .map(TyExpr::Is)
        .or_else(|| value.and_then(|v| expr_ty(v, ctx)))?;
    Some(FieldDef { name: oneline(text(name, ctx.src)), ty })
}

fn fields_of(node: Node, ctx: &Ctx) -> Vec<FieldDef> {
    let mut out = Vec::new();
    let add = |out: &mut Vec<FieldDef>, name: Node, ty: Option<Node>, value: Option<Node>| {
        out.extend(field_def(name, ty, value, ctx));
    };
    // the body holding the fields: a rust struct's list, a go `struct_type`'s, a class body
    let body = node
        .child_by_field_name("body")
        .or_else(|| node.child_by_field_name("type").filter(|t| t.kind() == "struct_type").and_then(|t| first_child_of_kind(t, "field_declaration_list")));
    let Some(body) = body else { return out };
    let mut cursor = body.walk();
    let members: Vec<Node> = body.named_children(&mut cursor).collect();
    // a rust tuple struct's fields are its positions
    if body.kind() == "ordered_field_declaration_list" {
        let mut cursor = body.walk();
        let types: Vec<Node> = body.children_by_field_name("type", &mut cursor).collect();
        for (i, t) in types.into_iter().enumerate() {
            if let Some(ty) = Ty::parse(&oneline(text(t, ctx.src)), ctx.lang) {
                out.push(FieldDef { name: i.to_string(), ty: TyExpr::Is(ty) });
            }
        }
        return out;
    }
    for m in members {
        let f = |name: &str| m.child_by_field_name(name);
        match (ctx.lang, m.kind()) {
            (Language::Rust, "field_declaration") => {
                if let Some(name) = f("name") {
                    add(&mut out, name, f("type"), None);
                }
            }
            (Language::Go, "field_declaration") => {
                let mut c = m.walk();
                let names: Vec<Node> = m.children_by_field_name("name", &mut c).collect();
                // an embedded type is a field named after it
                if names.is_empty() {
                    if let Some(t) = f("type") {
                        let named = Ty::parse(&oneline(text(t, ctx.src)), ctx.lang);
                        if let Some(ty) = named {
                            out.push(FieldDef { name: ty.name.clone(), ty: TyExpr::Is(ty) });
                        }
                    }
                }
                for n in names {
                    add(&mut out, n, f("type"), None);
                }
            }
            (Language::Cpp | Language::C, "field_declaration") => {
                let mut c = m.walk();
                let declarators: Vec<Node> = m.children_by_field_name("declarator", &mut c).collect();
                for d in declarators {
                    if let Some(name) = declarator_name(d) {
                        add(&mut out, name, f("type"), None);
                    }
                }
            }
            (Language::TypeScript | Language::Tsx | Language::JavaScript, "public_field_definition" | "field_definition" | "property_signature") => {
                if let Some(name) = f("name").or_else(|| f("property")) {
                    add(&mut out, name, f("type"), f("value"));
                }
            }
            // `constructor(private readonly store: Store)` declares a field too
            (Language::TypeScript | Language::Tsx, "method_definition") if f("name").is_some_and(|n| text(n, ctx.src) == "constructor") => {
                let Some(list) = f("parameters") else { continue };
                let mut c = list.walk();
                let ps: Vec<Node> = list.named_children(&mut c).collect();
                for p in ps {
                    let mut pc = p.walk();
                    let declares = p.children(&mut pc).any(|k| matches!(k.kind(), "accessibility_modifier" | "readonly"));
                    if let (true, Some(name)) = (declares, p.child_by_field_name("pattern")) {
                        add(&mut out, name, p.child_by_field_name("type"), None);
                    }
                }
            }
            (Language::CSharp, "field_declaration") => {
                let Some(decl) = first_child_of_kind(m, "variable_declaration") else { continue };
                let ty = decl.child_by_field_name("type");
                let mut c = decl.walk();
                let names: Vec<Node> = decl.named_children(&mut c).filter(|d| d.kind() == "variable_declarator").collect();
                for d in names {
                    if let Some(name) = d.child_by_field_name("name") {
                        add(&mut out, name, ty, None);
                    }
                }
            }
            (Language::CSharp, "property_declaration") => {
                if let Some(name) = f("name") {
                    add(&mut out, name, f("type"), None);
                }
            }
            // a class-level annotation: `store: Store`
            (Language::Python, "expression_statement") => {
                let Some(a) = m.named_child(0).filter(|a| a.kind() == "assignment") else { continue };
                if let Some(name) = a.child_by_field_name("left").filter(|l| l.kind() == "identifier") {
                    add(&mut out, name, a.child_by_field_name("type"), a.child_by_field_name("right"));
                }
            }
            _ => {}
        }
    }
    // a c# record's positional parameters are its properties
    if ctx.lang == Language::CSharp {
        if let Some(list) = first_child_of_kind(node, "parameter_list") {
            let mut c = list.walk();
            let ps: Vec<Node> = list.named_children(&mut c).filter(|p| p.kind() == "parameter").collect();
            for p in ps {
                if let Some(name) = p.child_by_field_name("name") {
                    add(&mut out, name, p.child_by_field_name("type"), None);
                }
            }
        }
    }
    out
}

// `self.store = Store()` / `this.store = make()` inside a method: a field of the type being defined, typed by what
// is assigned - where the type does not declare it
pub(super) fn member_assignment(node: Node, ctx: &Ctx) -> Option<FieldDef> {
    let (left, right, declared) = match (ctx.lang, node.kind()) {
        (Language::Python, "assignment") => (node.child_by_field_name("left")?, node.child_by_field_name("right"), node.child_by_field_name("type")),
        (Language::JavaScript | Language::TypeScript | Language::Tsx, "assignment_expression") => {
            (node.child_by_field_name("left")?, node.child_by_field_name("right"), None)
        }
        _ => return None,
    };
    let (object, name) = member_parts(left, ctx)?;
    if !matches!(text(object, ctx.src), "self" | "this") {
        return None;
    }
    let ty = declared
        .and_then(|t| written(&oneline(text(t, ctx.src)), ctx))
        .map(TyExpr::Is)
        .or_else(|| right.and_then(|r| expr_ty(r, ctx)))?;
    Some(FieldDef { name, ty })
}

// Kinds that open a scope of their own for the names bound inside them: a block, a closure, a loop
pub(super) fn opens_frame(lang: Language, kind: &str) -> bool {
    match lang {
        Language::Rust => matches!(kind, "block" | "closure_expression" | "for_expression" | "if_expression" | "while_expression" | "match_arm"),
        Language::Go => matches!(kind, "block" | "func_literal" | "for_statement" | "if_statement" | "type_case" | "expression_case" | "communication_case"),
        Language::JavaScript | Language::TypeScript | Language::Tsx => {
            matches!(kind, "statement_block" | "arrow_function" | "function_expression" | "for_in_statement" | "for_statement" | "catch_clause")
        }
        Language::CSharp => matches!(kind, "block" | "lambda_expression" | "foreach_statement" | "for_statement" | "catch_clause"),
        Language::Cpp | Language::C => matches!(kind, "compound_statement" | "lambda_expression" | "for_range_loop" | "for_statement"),
        _ => false,
    }
}
