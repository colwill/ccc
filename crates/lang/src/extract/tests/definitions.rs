use super::*;

// A binding that is really a type or an import must not also be filed as a constant - zig spells all
// three with `variable_declaration`, the one language where they can collide.
#[test]
fn zig_type_and_import_bindings_are_not_constants() {
    let src = "const std = @import(\"std\");\n\
               pub const Codec = struct { level: u8 };\n\
               pub const LIMIT: usize = 4;\n\
               var counter: usize = 0;\n";
    let ex = extract(Language::Zig, src).unwrap();
    let names: Vec<&str> = ex.consts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["LIMIT"], "only the value binding is a constant");
    assert!(ex.types.iter().any(|t| t.name == "Codec"));
    assert!(ex.imports.iter().any(|i| i.module == "std"));
}

#[test]
fn a_typedef_names_a_type_exactly_once() {
    // an anonymous typedef has nowhere but the typedef to carry its name
    let ex = extract(Language::Cpp, "typedef struct { int x; } Anon;\n").unwrap();
    assert!(ex.types.iter().any(|t| t.name == "Anon"), "{:?}", ex.types);
    // a named one is already recorded by the struct, and must not be
    // recorded a second time by the typedef around it
    let ex = extract(Language::C, "typedef struct Codec { int x; } Codec;\n").unwrap();
    assert_eq!(ex.types.iter().filter(|t| t.name == "Codec").count(), 1, "{:?}", ex.types);
}

#[test]
fn enum_members_are_indexed_without_swallowing_struct_fields() {
    let zig = "pub const Mode = enum {\n\
               \x20   fast,\n\
               \x20   small,\n\
               };\n\
               pub const Codec = struct {\n\
               \x20   level: u8,\n\
               \x20   name: u8,\n\
               };\n";
    let ex = extract(Language::Zig, zig).unwrap();
    let consts: Vec<(&str, Option<&str>)> =
        ex.consts.iter().map(|c| (c.name.as_str(), c.ty.as_deref())).collect();
    // zig spells a variant and a struct field the same way
    assert_eq!(consts, vec![("fast", Some("Mode")), ("small", Some("Mode"))]);

    let odin = "package p\n\
                \n\
                Mode :: enum {\n\
                \x20   Fast,\n\
                \x20   Small,\n\
                }\n\
                \n\
                Handle :: distinct int\n";
    let ex = extract(Language::Odin, odin).unwrap();
    let consts: Vec<(&str, Option<&str>)> =
        ex.consts.iter().map(|c| (c.name.as_str(), c.ty.as_deref())).collect();
    assert_eq!(consts, vec![("Fast", Some("Mode")), ("Small", Some("Mode"))]);
    // `distinct` declares a type - it shares a node kind with every other
    // `::` binding, so it is easy to file as a value by mistake
    assert!(
        ex.types.iter().any(|t| t.name == "Handle" && t.kind == "alias"),
        "{:?}", ex.types
    );
}

// A doc comment is not always the definition's immediate predecessor: attributes sit between, and
// `export` / decorators / a `const` binding wrap the definition so the comment belongs to the wrapper
#[test]
fn a_doc_comment_survives_attributes_and_wrappers() {
    struct Case {
        lang: Language,
        src: &'static str,
        func: &'static str,
        doc: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            lang: Language::Rust,
            src: "/// Exported to C.\n#[no_mangle]\npub extern \"C\" fn init() -> u32 { 1 }\n",
            func: "init",
            doc: "Exported to C.",
        },
        Case {
            lang: Language::Rust,
            src: "/// Two attributes deep.\n#[inline]\n#[must_use]\npub fn go() -> u32 { 1 }\n",
            func: "go",
            doc: "Two attributes deep.",
        },
        Case {
            lang: Language::Python,
            src: "# Decorated.\n@staticmethod\ndef run():\n    return 1\n",
            func: "run",
            doc: "Decorated.",
        },
        Case {
            lang: Language::TypeScript,
            src: "// Exported.\nexport function run(): number { return 1; }\n",
            func: "run",
            doc: "Exported.",
        },
        Case {
            lang: Language::TypeScript,
            src: "/** Bound to a name. */\nexport const run = () => 1;\n",
            func: "run",
            doc: "Bound to a name.",
        },
        Case {
            lang: Language::JavaScript,
            src: "// Plain arrow const.\nconst run = () => 1;\n",
            func: "run",
            doc: "Plain arrow const.",
        },
        Case {
            lang: Language::CSharp,
            src: "class C {\n  // Attributed.\n  [Obsolete]\n  public int Run() { return 1; }\n}\n",
            func: "Run",
            doc: "Attributed.",
        },
    ];
    for c in CASES {
        let ex = extract(c.lang, c.src).unwrap();
        let f = ex
            .funcs
            .iter()
            .find(|f| f.name == c.func)
            .unwrap_or_else(|| panic!("{}: no `{}`", c.lang.as_str(), c.func));
        assert_eq!(f.comment.as_deref(), Some(c.doc), "{}", c.lang.as_str());
    }
}

// tthe relaxation must not reach backwards past unrelated code: a comment
// that documents something else is not this definition's summary
#[test]
fn a_distant_or_unrelated_comment_is_not_adopted() {
    let src = "// Documents the constant.\nconst LIMIT: u32 = 4;\n\npub fn undocumented() -> u32 { LIMIT }\n";
    let ex = extract(Language::Rust, src).unwrap();
    let f = ex.funcs.iter().find(|f| f.name == "undocumented").unwrap();
    assert_eq!(f.comment, None, "a comment on the previous item is not a doc");
}

#[test]
fn an_inline_test_module_is_not_declared_structure() {
    // `mod tests` is a module the grammar sees and the project is not built
    // from - counting it would put a 1 on nearly every Rust file
    let src = "pub mod real;\n\
               pub fn charge(c: u64) -> u64 { c }\n\
               #[cfg(test)]\n\
               mod tests {\n\
                   mod nested_helpers {}\n\
                   #[test]\n\
                   fn t() { assert_eq!(charge(1), 1); }\n\
               }\n";
    let ex = extract(Language::Rust, src).unwrap();
    assert_eq!(ex.modules, vec!["real"]);
}

#[test]
fn cpp_enumerators_are_const_defs() {
    let src = "enum class Color { Red, Green };\n";
    let ex = extract(Language::Cpp, src).unwrap();
    assert!(ex
        .consts
        .iter()
        .any(|c| c.name == "Red" && c.ty.as_deref() == Some("Color")));
}

#[test]
fn ts_enum_members_and_usages() {
    let src = "enum Color { Red, Green = 2 }\n\
               function paint(): Color { return Color.Red; }\n";
    let ex = extract(Language::TypeScript, src).unwrap();
    assert!(ex
        .consts
        .iter()
        .any(|c| c.name == "Red" && c.ty.as_deref() == Some("Color")));
    assert!(ex
        .consts
        .iter()
        .any(|c| c.name == "Green" && c.ty.as_deref() == Some("Color")));
    assert!(ex.uses.iter().any(|u| u.name == "Red"
        && u.qualifier.as_deref() == Some("Color")
        && u.caller == "paint"));
}

#[test]
fn python_enum_class_members_are_const_defs() {
    let src = "from enum import Enum\n\
               class Color(Enum):\n\
               \x20   RED = 1\n\
               \x20   GREEN = 2\n\
               class Plain:\n\
               \x20   SIZE = 4\n\
               BORING = 3\n\
               def paint():\n\
               \x20   return Color.RED\n";
    let ex = extract(Language::Python, src).unwrap();
    // Enum members become const defs typed by their class
    assert!(ex
        .consts
        .iter()
        .any(|c| c.name == "RED" && c.ty.as_deref() == Some("Color")));
    // plain class attributes stay excluded, module consts unaffected
    assert!(!ex.consts.iter().any(|c| c.name == "SIZE"));
    assert!(ex.consts.iter().any(|c| c.name == "BORING"));
    // the usage pairs up via the attribute capture
    assert!(ex
        .uses
        .iter()
        .any(|u| u.name == "RED" && u.qualifier.as_deref() == Some("Color")));
}

#[test]
fn ts_arrow_is_a_func() {
    let src = "const add = (a: number, b: number): number => a + b;\n\
               function main(): void { add(1, 2); }\n";
    let ex = extract(Language::TypeScript, src).unwrap();
    // the lambda is recorded as a func, not a const.
    assert!(ex.funcs.iter().any(|f| f.name == "add"));
    assert!(!ex.consts.iter().any(|c| c.name == "add"));
    assert!(ex.refs.iter().any(|r| r.target_name == "add"));
}

#[test]
fn python_only_shouting_snek_is_const() {
    // nb explicit `\n` + spaces so the class body indentation survives
    let src = "MAX_SIZE = 10\nratio = 1.5\nclass C:\n    ATTR = 3\n";
    let ex = extract(Language::Python, src).unwrap();
    assert!(ex.consts.iter().any(|c| c.name == "MAX_SIZE"));
    // lowercase module var filtered out
    assert!(!ex.consts.iter().any(|c| c.name == "ratio"));
    // class attribute is not a module const
    assert!(!ex.consts.iter().any(|c| c.name == "ATTR"));
}

#[test]
fn ts_module_identity_comes_from_namespace_blocks_only() {
    // the two TS forms that actually name a scope
    let ns = extract(
        Language::TypeScript,
        "namespace Billing { export function a(): number { return 1; } }\n",
    )
    .unwrap();
    assert_eq!(ns.modules, vec!["Billing"]);
    let legacy = extract(
        Language::TypeScript,
        "module Legacy { export function b(): number { return 2; } }\n",
    )
    .unwrap();
    assert_eq!(legacy.modules, vec!["Legacy"]);
    // `declare module "ext"` describes someone else's package
    let ambient = extract(
        Language::TypeScript,
        "declare module \"ext\" { export function e(): void; }\n",
    )
    .unwrap();
    assert!(ambient.modules.is_empty(), "{:?}", ambient.modules);
    // and the two forms that carry no name at all: in ES-module and CommonJS
    // code every file is already a module, so neither groups anything
    for src in [
        "function c() { return 3; }\nmodule.exports = { c };\n",
        "export function d(): number { return 4; }\n",
    ] {
        let ex = extract(Language::TypeScript, src).unwrap();
        assert!(ex.modules.is_empty(), "{src} -> {:?}", ex.modules);
    }
}

#[test]
fn js_let_is_not_a_const() {
    let src = "const KEEP = 1;\n\
               let drop = 2;\n\
               var also = 3;\n";
    let ex = extract(Language::JavaScript, src).unwrap();
    assert!(ex.consts.iter().any(|c| c.name == "KEEP"));
    assert!(!ex.consts.iter().any(|c| c.name == "drop"));
    assert!(!ex.consts.iter().any(|c| c.name == "also"));
}

// What a definition says of how far it can be named from, and only what it says for certain: a rust function
// without a bare `pub` stays in its crate unless a trait carries it; an uncapitalised go name stays in its
// package; a C or C++ `static` free function stays in its file. Everything else is open.
#[test]
fn a_definition_says_how_far_it_can_be_named_from() {
    let rust = "pub fn open() {}\n\
                fn private() {}\n\
                pub(crate) fn crate_wide() {}\n\
                pub(super) fn parent() {}\n\
                pub struct Ledger;\n\
                impl Ledger {\n\
                \x20   pub fn post(&self) {}\n\
                \x20   fn audit(&self) {}\n\
                }\n\
                impl std::fmt::Display for Ledger {\n\
                \x20   fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { Ok(()) }\n\
                }\n\
                pub trait Store {\n\
                \x20   fn get(&self) -> u32;\n\
                \x20   fn put(&self) {}\n\
                }\n";
    let go = "package money\n\
              func Charge(c int) int { return c }\n\
              func round(c int) int { return c }\n\
              type Ledger struct{}\n\
              func (l Ledger) Post() {}\n\
              func (l Ledger) audit() {}\n";
    let c = "static int round(int c) { return c; }\nint charge(int c) { return round(c); }\n";
    let cpp = "class Ledger {\npublic:\n  static Ledger open() { return Ledger(); }\n};\n\
               static int round(int c) { return c; }\nint charge(int c) { return c; }\n";
    let seen = |lang: Language, src: &str| -> Vec<(String, Visibility)> {
        extract(lang, src).unwrap().funcs.iter().map(|f| (f.name.clone(), f.visibility)).collect()
    };
    let named = |pairs: &[(&str, Visibility)]| -> Vec<(String, Visibility)> {
        pairs.iter().map(|(n, v)| (n.to_string(), *v)).collect()
    };
    use Visibility::{Crate, File, Open, Package};
    assert_eq!(
        seen(Language::Rust, rust),
        named(&[
            ("open", Open),
            ("private", Crate),
            ("crate_wide", Crate),
            ("parent", Crate),
            ("post", Open),
            ("audit", Crate),
            // a trait's functions, and an impl of one, are as visible as the trait
            ("fmt", Open),
            ("get", Open),
            ("put", Open),
        ])
    );
    assert_eq!(
        seen(Language::Go, go),
        named(&[("Charge", Open), ("round", Package), ("Post", Open), ("audit", Package)])
    );
    assert_eq!(seen(Language::C, c), named(&[("round", File), ("charge", Open)]));
    // a class's `static` member is the class's, not the file's
    assert_eq!(seen(Language::Cpp, cpp), named(&[("open", Open), ("round", File), ("charge", Open)]));
}
