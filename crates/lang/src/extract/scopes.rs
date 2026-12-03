use super::*;

pub(super) fn type_scope(node: Node, kind: &str, ctx: &Ctx) -> Option<(String, Option<String>)> {
    let name_of = |field: &str| {
        node.child_by_field_name(field)
            .map(|n| oneline(text(n, ctx.src)))
    };
    match (ctx.lang, kind) {
        (Language::Rust, "impl_item") => Some((name_of("type")?, Some("self".to_string()))),
        (Language::Rust, "trait_item") => Some((name_of("name")?, Some("self".to_string()))),
        (Language::Python, "class_definition") => {
            Some((name_of("name")?, Some("self".to_string())))
        }
        (
            Language::JavaScript | Language::TypeScript | Language::Tsx,
            "class_declaration" | "class" | "abstract_class_declaration",
        ) => Some((name_of("name")?, Some("this".to_string()))),
        (Language::Cpp, "class_specifier" | "struct_specifier") => {
            Some((name_of("name")?, Some("this".to_string())))
        }
        (
            Language::CSharp,
            "class_declaration" | "struct_declaration" | "interface_declaration"
            | "record_declaration",
        ) => Some((name_of("name")?, Some("this".to_string()))),
        // zig methods live in an anonymous struct bound to a name receiver is `self`
        (Language::Zig, "struct_declaration" | "union_declaration" | "opaque_declaration") => {
            let name = type_def_name(node, ctx)?;
            Some((oneline(text(name, ctx.src)), Some("self".to_string())))
        }
        // rpcs are the service's methods; there is no receiver to call through
        (Language::Proto, "service") => {
            let name = type_def_name(node, ctx)?;
            Some((oneline(text(name, ctx.src)), None))
        }
        _ => None,
    }
}

// `static int Charge(this Client c, int amt)` 
// the `this` before Client qualifies as an extension method
fn csharp_extension_receiver(node: Node, ctx: &Ctx) -> Option<(String, Option<String>)> {
    let list = first_child_of_kind(node, "parameter_list")?;
    let first = list.named_children(&mut list.walk()).find(|p| p.kind() == "parameter")?;
    let mut cursor = first.walk();
    let extends = first
        .children(&mut cursor)
        .any(|c| c.kind() == "modifier" && text(c, ctx.src).trim() == "this");
    if !extends {
        return None;
    }
    let ty = oneline(text(first.child_by_field_name("type")?, ctx.src));
    let recv = first
        .child_by_field_name("name")
        .map(|n| oneline(text(n, ctx.src)));
    Some((ty, recv))
}

// if it is a method the enclosing type scope or for go... the method's own receiver
pub(super) fn func_owner(node: Node, ctx: &Ctx) -> Option<(String, Option<String>)> {
    if ctx.lang == Language::Go && node.kind() == "method_declaration" {
        return go_receiver(node, ctx.src);
    }
    if ctx.lang == Language::CSharp {
        if let Some(owner) = csharp_extension_receiver(node, ctx) {
            return Some(owner);
        }
    }
    // C++ methods are often defined out of line as `Class::method` rather than
    // nested inside the class body, so the owner comes from the qualified name.
    if ctx.lang == Language::Cpp {
        if let Some(owner) = cpp_qualified_owner(node, ctx) {
            return Some(owner);
        }
    }
    match ctx.scope_stack.last() {
        Some(Scope::Type { name, recv }) => Some((name.clone(), recv.clone())),
        _ => None,
    }
}

// declarator chain of a C++ `function_definition`, stepping through pointer /
// reference declarators to the innermost `function_declarator`
pub(super) fn cpp_function_declarator(node: Node) -> Option<Node> {
    let mut cur = node.child_by_field_name("declarator")?;
    loop {
        match cur.kind() {
            "function_declarator" => return Some(cur),
            "pointer_declarator" | "reference_declarator" | "parenthesized_declarator" => {
                cur = cur.child_by_field_name("declarator")?;
            }
            _ => return None,
        }
    }
}

// For an out-of-line C++ definition `Class::method`, the owning type (`Class`)
// with a `this` receiver. Returns `None` for free functions and in-body methods.
pub(super) fn cpp_qualified_owner(node: Node, ctx: &Ctx) -> Option<(String, Option<String>)> {
    let decl = cpp_function_declarator(node)?;
    let name = decl.child_by_field_name("declarator")?;
    if name.kind() == "qualified_identifier" {
        let scope = name.child_by_field_name("scope")?;
        return Some((oneline(text(scope, ctx.src)), Some("this".to_string())));
    }
    None
}

fn go_receiver(node: Node, src: &str) -> Option<(String, Option<String>)> {
    let recv = node.child_by_field_name("receiver")?;
    let mut cursor = recv.walk();
    for child in recv.children(&mut cursor) {
        if child.kind() != "parameter_declaration" {
            continue;
        }
        let ty_node = child.child_by_field_name("type")?;
        let ty = oneline(text(ty_node, src));
        let ty = ty.trim_start_matches(['*', '&']).trim().to_string();
        let var = child
            .child_by_field_name("name")
            .map(|n| oneline(text(n, src)));
        return Some((ty, var));
    }
    None
}

// The node carrying a type definition's name
pub(super) fn type_def_name<'a>(node: Node<'a>, ctx: &Ctx) -> Option<Node<'a>> {
    if let Some(n) = node.child_by_field_name("name") {
        return Some(n);
    }
    match ctx.lang {
        // `typedef struct {...} Codec;` names the type on the typedef
        Language::C | Language::Cpp if node.kind() == "type_definition" => {
            if node
                .child_by_field_name("type")
                .and_then(|t| t.child_by_field_name("name"))
                .is_some()
            {
                return None;
            }
            node.child_by_field_name("declarator")
                .filter(|d| d.kind() == "type_identifier")
        }
        // `pub const Codec = struct { ... };` - the struct is anonymous and the
        // name belongs to the binding around it
        Language::Zig => {
            let parent = node.parent()?;
            if parent.kind() != "variable_declaration" {
                return None;
            }
            first_child_of_kind(parent, "identifier")
        }
        // `Codec :: struct { ... }` - an unlabelled identifier child
        Language::Odin => first_child_of_kind(node, "identifier"),
        // `message Invoice` -> `message_name`, and likewise for enum/service
        Language::Proto => first_child_of_kind(node, &format!("{}_name", node.kind())),
        _ => None,
    }
}
