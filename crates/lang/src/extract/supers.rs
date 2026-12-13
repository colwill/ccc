use super::*;

// What a definition says a type is besides itself: `impl Store for Mem`, `class Mem extends Base implements
// Store`, `class Mem : IStore`, `class Mem : public Base`, `class Mem(Base)`, a go struct embedding `Base`. Only
// what is written: a go type that has an interface's methods says nothing of it, and is matched to it once the
// whole map is read, by the methods each holds (`interface_methods`, `Func::sig`).
pub(super) fn supers(node: Node, ctx: &Ctx) -> Vec<Super> {
    let (ty, of): (Node, Vec<Node>) = match (ctx.lang, node.kind()) {
        (Language::Rust, "impl_item") => {
            let Some(of) = node.child_by_field_name("trait") else { return Vec::new() };
            let Some(ty) = node.child_by_field_name("type") else { return Vec::new() };
            (ty, vec![of])
        }
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "class_declaration" | "abstract_class_declaration" | "class" | "interface_declaration",
        ) => {
            let Some(name) = node.child_by_field_name("name") else { return Vec::new() };
            let mut of = Vec::new();
            for clause in children(node).filter(|c| matches!(c.kind(), "class_heritage" | "extends_type_clause")) {
                for part in children(clause) {
                    match part.kind() {
                        // `extends Base<T>`: the value is the class
                        "extends_clause" => of.extend(part.child_by_field_name("value")),
                        "implements_clause" => of.extend(children(part)),
                        _ => of.push(part),
                    }
                }
            }
            (name, of)
        }
        (
            Language::CSharp,
            "class_declaration" | "struct_declaration" | "interface_declaration" | "record_declaration"
            | "record_struct_declaration",
        ) => {
            let Some(name) = node.child_by_field_name("name") else { return Vec::new() };
            let of = children(node).filter(|c| c.kind() == "base_list").flat_map(children).collect();
            (name, of)
        }
        (Language::Cpp, "class_specifier" | "struct_specifier") => {
            let Some(name) = node.child_by_field_name("name") else { return Vec::new() };
            let of = children(node)
                .filter(|c| c.kind() == "base_class_clause")
                .flat_map(children)
                .filter(|c| c.kind() != "access_specifier")
                .collect();
            (name, of)
        }
        (Language::Python, "class_definition") => {
            let Some(name) = node.child_by_field_name("name") else { return Vec::new() };
            let of = node
                .child_by_field_name("superclasses")
                .into_iter()
                .flat_map(children)
                .filter(|c| matches!(c.kind(), "identifier" | "attribute" | "subscript"))
                .collect();
            (name, of)
        }
        (Language::Go, "type_spec") => {
            let Some(name) = node.child_by_field_name("name") else { return Vec::new() };
            let Some(body) = node.child_by_field_name("type") else { return Vec::new() };
            let of = match body.kind() {
                // a field written as a type alone is embedded: its methods are the struct's
                "struct_type" => children(body)
                    .filter(|c| c.kind() == "field_declaration_list")
                    .flat_map(children)
                    .filter(|f| f.kind() == "field_declaration" && f.child_by_field_name("name").is_none())
                    .filter_map(|f| f.child_by_field_name("type"))
                    .collect(),
                // an interface embedded by its name; a union or a `~int` is a constraint's type set, no interface
                "interface_type" => children(body)
                    .filter(|c| c.kind() == "type_elem")
                    .filter_map(|e| embedded(e))
                    .collect(),
                _ => Vec::new(),
            };
            (name, of)
        }
        _ => return Vec::new(),
    };
    let ty = super::funcs::owner_name(&oneline(text(ty, ctx.src)), ctx.lang);
    of.into_iter()
        .filter_map(|o| Ty::parse(&oneline(text(o, ctx.src)), ctx.lang))
        .map(|o| o.name)
        .filter(|o| !o.is_empty() && *o != ty && o.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .map(|of| Super { ty: ty.clone(), of })
        .collect()
}

fn children(node: Node) -> impl Iterator<Item = Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect::<Vec<_>>().into_iter()
}

// a go interface's `type_elem` that names one interface - `Reader`, `io.Closer`, `Store[T]` - rather than a set of
// types a constraint allows
fn embedded(elem: Node) -> Option<Node> {
    let mut kids = children(elem);
    let one = kids.next()?;
    let named = matches!(one.kind(), "type_identifier" | "qualified_type" | "generic_type");
    (named && kids.next().is_none()).then_some(one)
}

// A go interface's kind and the methods it asks for, each with its signature - `None` for anything else. A
// constraint lists types (`~int | ~string`) no value is of, and asks for nothing a call could go through.
pub(super) fn go_interface(node: Node, params: &[String], ctx: &Ctx) -> Option<(&'static str, Vec<MethodSig>)> {
    if ctx.lang != Language::Go || node.kind() != "type_spec" {
        return None;
    }
    let body = node.child_by_field_name("type").filter(|b| b.kind() == "interface_type")?;
    let elems: Vec<Node> = children(body).collect();
    if elems.iter().any(|e| e.kind() == "type_elem" && embedded(*e).is_none()) {
        return Some(("constraint", Vec::new()));
    }
    let methods = elems
        .into_iter()
        .filter(|e| e.kind() == "method_elem")
        .filter_map(|m| {
            let name = oneline(text(m.child_by_field_name("name")?, ctx.src));
            Some(MethodSig { name, sig: go_sig(m, params, ctx)? })
        })
        .collect();
    Some(("interface", methods))
}

// What a go method or an interface's method takes and hands back, as Go matches one to the other: the types
// alone, in order, each name dropped and the package qualifier with it - `(k, v string) (n int, err error)` is
// `(string,string)(int,error)`. The type parameters of the receiver's type, or of the interface, stand as `$0`,
// `$1`.. by their place, so `Put(v T)` on a `Store[T]` reads as `Put(v V)` on a `Putter[V]` does.
pub(super) fn go_sig(node: Node, params: &[String], ctx: &Ctx) -> Option<String> {
    let types = |list: Node| -> Vec<String> {
        let mut out = Vec::new();
        for p in children(list) {
            let Some(ty) = p.child_by_field_name("type") else { continue };
            let ty = go_type(text(ty, ctx.src), params);
            match p.kind() {
                "variadic_parameter_declaration" => out.push(format!("...{ty}")),
                "parameter_declaration" => {
                    let mut cursor = p.walk();
                    let names = p.children_by_field_name("name", &mut cursor).count().max(1);
                    out.extend(std::iter::repeat(ty).take(names));
                }
                _ => {}
            }
        }
        out
    };
    let takes = types(node.child_by_field_name("parameters")?);
    let gives = match node.child_by_field_name("result") {
        Some(r) if r.kind() == "parameter_list" => types(r),
        Some(r) => vec![go_type(text(r, ctx.src), params)],
        None => Vec::new(),
    };
    Some(format!("({})({})", takes.join(","), gives.join(",")))
}

// the type parameters a go method's receiver is written with - the `K` of `func (s *Store[K]) Put(v K)`, which
// need not be the name its type was declared with
pub(super) fn receiver_params(node: Node, ctx: &Ctx) -> Vec<String> {
    let recv = node.child_by_field_name("receiver").and_then(|r| children(r).next()).and_then(|p| p.child_by_field_name("type"));
    let Some(ty) = recv.and_then(|t| Ty::parse(text(t, ctx.src), ctx.lang)) else { return Vec::new() };
    ty.args.into_iter().filter(|a| a.args.is_empty()).map(|a| a.name).collect()
}

// a go type as both sides of a match write it: no space but what separates two words, no package qualifier,
// `interface{}` as `any`, a type parameter by its place
fn go_type(raw: &str, params: &[String]) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in raw.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            tokens.push(std::mem::take(&mut word));
        }
        if !c.is_whitespace() {
            tokens.push(c.to_string());
        }
    }
    if !word.is_empty() {
        tokens.push(word);
    }
    let is_word = |t: &str| t.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let mut out = String::new();
    let mut last_word = false;
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i];
        // `billing.Fee`: the package is the import's to say, and the type is read by its name as everywhere else
        if is_word(t) && tokens.get(i + 1).is_some_and(|d| d == ".") && tokens.get(i + 2).is_some_and(|n| is_word(n)) {
            i += 2;
            continue;
        }
        let t = match params.iter().position(|p| p == t) {
            Some(at) => format!("${at}"),
            None => t.clone(),
        };
        if last_word && is_word(&t) {
            out.push(' ');
        }
        last_word = is_word(&t) || t.starts_with('$');
        out.push_str(&t);
        i += 1;
    }
    out.replace("interface{}", "any")
}
