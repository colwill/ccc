use super::*;

pub(super) fn const_eligible(ctx: &Ctx) -> bool {
    if ctx.in_function() {
        return false;
    }
    match ctx.lang {
        // treat class/struct members as not module-level consts
        Language::Python
        | Language::JavaScript
        | Language::TypeScript
        | Language::Tsx
        | Language::Cpp
        | Language::C
        | Language::Zig => !ctx.in_type(),
        Language::CSharp => true,
        Language::Rust | Language::Go | Language::Odin | Language::Proto => true,
    }
}

pub(super) fn extract_consts(node: Node, ctx: &mut Ctx) {
    match ctx.lang {
        Language::Rust => {
            if let Some(name) = node.child_by_field_name("name") {
                let ty = node
                    .child_by_field_name("type")
                    .map(|n| oneline(text(n, ctx.src)));
                ctx.consts.push(Const {
                    line: pos(name).0,
                    end_line: last_line(node),
                    name: oneline(text(name, ctx.src)),
                    ty,
                });
            }
        }
        Language::Python => {
            if let Some(left) = node.child_by_field_name("left") {
                if left.kind() == "identifier" {
                    let name = oneline(text(left, ctx.src));
                    // Python has no real const; use the SHOUTY_SNEK_CASE
                    if !is_shouting_snek(&name) {
                        return;
                    }
                    let ty = node
                        .child_by_field_name("type")
                        .map(|n| oneline(text(n, ctx.src)))
                        // Enum members are typed by their owning class
                        .or_else(|| ctx.enum_types.last().cloned());
                    ctx.consts.push(Const {
                        line: pos(left).0,
                        end_line: last_line(node),
                        name,
                        ty,
                    });
                }
            }
        }
        Language::JavaScript | Language::TypeScript | Language::Tsx => {
            if node.kind() != "lexical_declaration" || !has_const_keyword(node) {
                return;
            }
            let mut cursor = node.walk();
            for decl in node.children(&mut cursor) {
                if decl.kind() != "variable_declarator" {
                    continue;
                }
                // function-valued declarators are captured as functions instead
                if let Some(v) = decl.child_by_field_name("value") {
                    if matches!(v.kind(), "arrow_function" | "function_expression") {
                        continue;
                    }
                }
                if let Some(name) = decl.child_by_field_name("name") {
                    if name.kind() != "identifier" {
                        continue;
                    }
                    let ty = decl.child_by_field_name("type").map(|n| {
                        let t = oneline(text(n, ctx.src));
                        t.strip_prefix(':')
                            .map(|s| s.trim().to_string())
                            .unwrap_or(t)
                    });
                    ctx.consts.push(Const {
                        line: pos(name).0,
                        end_line: last_line(decl),
                        name: oneline(text(name, ctx.src)),
                        ty,
                    });
                }
            }
        }
        Language::Go => {
            // const_spec / var_spec: identifiers before an optional type
            let ty = node
                .child_by_field_name("type")
                .map(|n| oneline(text(n, ctx.src)));
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "identifier" {
                    ctx.consts.push(Const {
                        line: pos(child).0,
                        end_line: last_line(node),
                        name: oneline(text(child, ctx.src)),
                        ty: ty.clone(),
                    });
                }
            }
        }
        Language::CSharp => {
            // a plain field is mutable state; `const` and `readonly` are the
            // two ways C# says "this will not change"
            let mut cursor = node.walk();
            let is_const = node
                .children(&mut cursor)
                .any(|c| matches!(text(c, ctx.src).trim(), "const" | "readonly"));
            if !is_const {
                return;
            }
            let Some(decl) = first_child_of_kind(node, "variable_declaration") else {
                return;
            };
            let ty = decl
                .child_by_field_name("type")
                .map(|n| oneline(text(n, ctx.src)));
            let mut cursor = decl.walk();
            for d in decl.children(&mut cursor) {
                if d.kind() != "variable_declarator" {
                    continue;
                }
                if let Some(name) = d.child_by_field_name("name") {
                    ctx.consts.push(Const {
                        line: pos(name).0,
                        end_line: last_line(node),
                        name: oneline(text(name, ctx.src)),
                        ty: ty.clone(),
                    });
                }
            }
        }
        Language::Zig => {
            // `var` is mutable, so only `const` bindings are constants
            if first_child_of_kind(node, "const").is_none() {
                return;
            }
            // the same node shape also spells a type definition and an import;
            // both are recorded elsewhere and are not constants
            let mut cursor = node.walk();
            let bound_elsewhere = node.children(&mut cursor).any(|c| {
                ctx.lang.type_kinds().iter().any(|(k, _)| *k == c.kind())
                    || (c.kind() == "builtin_function"
                        && text(c, ctx.src).trim_start().starts_with("@import"))
            });
            if bound_elsewhere {
                return;
            }
            let Some(name) = first_child_of_kind(node, "identifier") else {
                return;
            };
            let ty = node
                .child_by_field_name("type")
                .map(|n| oneline(text(n, ctx.src)));
            ctx.consts.push(Const {
                line: pos(name).0,
                end_line: last_line(node),
                name: oneline(text(name, ctx.src)),
                ty,
            });
        }
        Language::Odin => {
            let Some(name) = first_child_of_kind(node, "identifier") else {
                return;
            };
            // `Handle :: distinct int` declares a type. It shares a node kind
            // with every other `::` binding, so the value is what tells them
            // apart.
            if first_child_of_kind(node, "distinct_type").is_some() {
                ctx.types.push(TypeDef {
                    line: pos(name).0,
                    head_line: pos(node).0,
                    end_line: last_line(node),
                    name: oneline(text(name, ctx.src)),
                    kind: "alias".to_string(),
                    params: Vec::new(),
                    fields: Vec::new(),
                    alias_of: None,
                    methods: Vec::new(),
                });
                return;
            }
            let ty = first_child_of_kind(node, "type").map(|n| oneline(text(n, ctx.src)));
            ctx.consts.push(Const {
                line: pos(name).0,
                end_line: last_line(node),
                name: oneline(text(name, ctx.src)),
                ty,
            });
        }
        Language::Cpp | Language::C => {
            // only `const`/`constexpr`/... declarations count as consts; plain
            // `int x = 5;` and function prototypes are skipped.
            if !cpp_is_const_decl(node, ctx.src) {
                return;
            }
            let ty = node
                .child_by_field_name("type")
                .map(|n| oneline(text(n, ctx.src)));
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if let Some((name, name_node)) = cpp_const_declarator_name(child, ctx) {
                    ctx.consts.push(Const {
                        line: pos(name_node).0,
                        end_line: last_line(child),
                        name,
                        ty: ty.clone(),
                    });
                }
            }
        }
        // no `const_kinds`, so never reached
        Language::Proto => {}
    }
}

// True if a C++ `declaration` carries a `const`/`constexpr`/... qualifier.
fn cpp_is_const_decl(node: Node, src: &str) -> bool {
    let mut cursor = node.walk();
    let is_const = node.children(&mut cursor).any(|c| {
        matches!(
            text(c, src).trim(),
            "const" | "constexpr" | "constinit" | "consteval"
        )
    });
    is_const
}

// Name of a single C++ declarator within a `declaration`, if it is a plain
// (possibly initialised) variable. Skips function prototypes and other shapes.
fn cpp_const_declarator_name<'a>(child: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    let inner = match child.kind() {
        "init_declarator" => child.child_by_field_name("declarator")?,
        "identifier" => return Some((oneline(text(child, ctx.src)), child)),
        _ => return None,
    };
    cpp_plain_name(inner, ctx)
}

// Step through pointer / reference / array declarators to a bare identifier.
// Returns `None` on a `function_declarator` (a prototype, not a constant).
fn cpp_plain_name<'a>(node: Node<'a>, ctx: &Ctx) -> Option<(String, Node<'a>)> {
    let mut cur = node;
    loop {
        match cur.kind() {
            "identifier" => return Some((oneline(text(cur, ctx.src)), cur)),
            "pointer_declarator" | "reference_declarator" | "array_declarator"
            | "init_declarator" => {
                cur = cur.child_by_field_name("declarator")?;
            }
            _ => return None,
        }
    }
}

pub(super) fn is_shouting_snek(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && name.chars().any(|c| c.is_ascii_uppercase())
}

fn has_const_keyword(node: Node) -> bool {
    let mut cursor = node.walk();
    let is_const = node.children(&mut cursor).any(|c| c.kind() == "const");
    is_const
}

// index one enum variant/enumerator as a const-like definition
pub(super) fn extract_variant(node: Node, ctx: &mut Ctx) {
    // proto: enum_field(identifier) < enum_body < enum(enum_name)
    if ctx.lang == Language::Proto {
        let Some(name) = first_child_of_kind(node, "identifier") else {
            return;
        };
        let ty = node
            .parent()
            .and_then(|body| body.parent())
            .and_then(|e| type_def_name(e, ctx))
            .map(|n| oneline(text(n, ctx.src)));
        ctx.consts.push(Const {
            line: pos(name).0,
            end_line: last_line(node),
            name: oneline(text(name, ctx.src)),
            ty,
        });
        return;
    }
    let Some(name) = node.child_by_field_name("name") else {
        return;
    };
    // zig spells an enum variant and a struct field the same way; only the
    // parent tells them apart
    if ctx.lang == Language::Zig {
        let Some(parent) = node.parent() else { return };
        if parent.kind() != "enum_declaration" {
            return;
        }
        let ty = type_def_name(parent, ctx).map(|n| oneline(text(n, ctx.src)));
        ctx.consts.push(Const {
            line: pos(name).0,
            end_line: last_line(node),
            name: oneline(text(name, ctx.src)),
            ty,
        });
        return;
    }
    // rust: enum_variant < enum_variant_list < enum_item(name);
    // cpp: enumerator < enumerator_list < enum_specifier(name)
    let ty = node
        .parent()
        .and_then(|list| list.parent())
        .and_then(|e| e.child_by_field_name("name"))
        .map(|n| oneline(text(n, ctx.src)));
    ctx.consts.push(Const {
        line: pos(name).0,
        end_line: last_line(node),
        name: oneline(text(name, ctx.src)),
        ty,
    });
}

// ts `enum Color { Red, Green = 2 }` - members become const-like definitions
// typed by the enum's name
pub(super) fn extract_ts_enum(node: Node, ctx: &mut Ctx) {
    let ty = node
        .child_by_field_name("name")
        .map(|n| oneline(text(n, ctx.src)));
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    let mut cursor = body.walk();
    for member in body.children(&mut cursor) {
        let name_node = match member.kind() {
            "property_identifier" => Some(member),
            "enum_assignment" => member.child_by_field_name("name"),
            _ => None,
        };
        if let Some(n) = name_node {
            ctx.consts.push(Const {
                line: pos(n).0,
                end_line: last_line(member),
                name: oneline(text(n, ctx.src)),
                ty: ty.clone(),
            });
        }
    }
}

// odin `Mode :: enum { Fast, Small }` - the members are bare identifiers with
// no node kind of their own, so they are read straight off the declaration
pub(super) fn extract_odin_enum(node: Node, ctx: &mut Ctx) {
    let ty = type_def_name(node, ctx).map(|n| oneline(text(n, ctx.src)));
    let mut cursor = node.walk();
    let members: Vec<Node> = node
        .children(&mut cursor)
        .filter(|c| c.kind() == "identifier")
        .collect();
    // the first identifier is the enum's own name, not a member
    for m in members.into_iter().skip(1) {
        ctx.consts.push(Const {
            line: pos(m).0,
            end_line: pos(m).0,
            name: oneline(text(m, ctx.src)),
            ty: ty.clone(),
        });
    }
}
