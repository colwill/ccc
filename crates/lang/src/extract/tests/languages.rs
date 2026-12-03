use super::*;

struct LangFixture {
    lang: Language,
    src: &'static str,
    func: &'static str,
    ret: Option<&'static str>,
    doc: &'static str,
    caller: &'static str,
    konst: &'static str,
    ty: &'static str,
    module: Option<&'static str>,
    import: &'static str,
    complexity: usize,
}

const LANG_FIXTURES: &[LangFixture] = &[
    LangFixture {
        lang: Language::C,
        src: "#include <stdio.h>\n\
              \n\
              static const int LIMIT = 4;\n\
              \n\
              typedef struct Codec { int level; } Codec;\n\
              \n\
              // Parse the level.\n\
              static int parse_level(const char* spec) {\n\
              \x20   for (int i = 0; i < LIMIT; i++) {\n\
              \x20       if (spec[i] == ' ') { return 1; }\n\
              \x20   }\n\
              \x20   return 0;\n\
              }\n\
              \n\
              int drive(const char* spec) { return parse_level(spec); }\n",
        func: "parse_level",
        ret: Some("int"),
        doc: "Parse the level.",
        caller: "drive",
        konst: "LIMIT",
        ty: "Codec",
        module: None,
        import: "stdio.h",
        complexity: 3,
    },
    LangFixture {
        lang: Language::CSharp,
        src: "using System.Text;\n\
              \n\
              namespace Billing\n\
              {\n\
              \x20   public class Client\n\
              \x20   {\n\
              \x20       public const int Limit = 4;\n\
              \n\
              \x20       // Parse the level.\n\
              \x20       public int ParseLevel(string spec)\n\
              \x20       {\n\
              \x20           for (int i = 0; i < Limit; i++)\n\
              \x20           {\n\
              \x20               if (spec.Length > 0) { return 1; }\n\
              \x20           }\n\
              \x20           return 0;\n\
              \x20       }\n\
              \n\
              \x20       public int Drive(string spec) { return ParseLevel(spec); }\n\
              \x20   }\n\
              }\n",
        func: "ParseLevel",
        ret: Some("int"),
        doc: "Parse the level.",
        caller: "Drive",
        konst: "Limit",
        ty: "Client",
        module: Some("Billing"),
        import: "System.Text",
        complexity: 3,
    },
    LangFixture {
        lang: Language::Zig,
        src: "const std = @import(\"std\");\n\
              \n\
              pub const LIMIT: usize = 4;\n\
              \n\
              pub const Codec = struct { level: u8 };\n\
              \n\
              /// Parse the level.\n\
              pub fn parseLevel(spec: []const u8) u8 {\n\
              \x20   for (spec) |ch| {\n\
              \x20       if (ch == ' ') return 1;\n\
              \x20   }\n\
              \x20   return 0;\n\
              }\n\
              \n\
              pub fn drive(spec: []const u8) u8 {\n\
              \x20   return parseLevel(spec);\n\
              }\n",
        func: "parseLevel",
        ret: Some("u8"),
        doc: "Parse the level.",
        caller: "drive",
        konst: "LIMIT",
        ty: "Codec",
        module: None,
        import: "std",
        complexity: 3,
    },
    LangFixture {
        lang: Language::Odin,
        src: "package codec\n\
              \n\
              import \"core:fmt\"\n\
              \n\
              LIMIT :: 4\n\
              \n\
              Codec :: struct { level: u8 }\n\
              \n\
              // Parse the level.\n\
              parse_level :: proc(spec: string) -> u8 {\n\
              \x20   for i := 0; i < LIMIT; i += 1 {\n\
              \x20       if spec[i] == ' ' {\n\
              \x20           return 1\n\
              \x20       }\n\
              \x20   }\n\
              \x20   return 0\n\
              }\n\
              \n\
              drive :: proc(spec: string) -> u8 {\n\
              \x20   return parse_level(spec)\n\
              }\n",
        func: "parse_level",
        ret: Some("u8"),
        doc: "Parse the level.",
        caller: "drive",
        konst: "LIMIT",
        ty: "Codec",
        module: Some("codec"),
        import: "core:fmt",
        complexity: 3,
    },
];

#[test]
fn new_languages_extract_the_same_shapes() {
    for f in LANG_FIXTURES {
        let name = f.lang.as_str();
        let ex = extract(f.lang, f.src).unwrap_or_else(|| panic!("{name}: parse failed"));

        let func = ex
            .funcs
            .iter()
            .find(|x| x.name == f.func)
            .unwrap_or_else(|| panic!("{name}: no `{}` in {:?}", f.func,
                ex.funcs.iter().map(|x| &x.name).collect::<Vec<_>>()));
        assert_eq!(func.ret.as_deref(), f.ret, "{name}: return type");
        assert_eq!(func.comment.as_deref(), Some(f.doc), "{name}: doc comment");
        assert_eq!(func.metrics.complexity(), f.complexity, "{name}: complexity");
        assert_eq!(func.metrics.max_loop_depth(), 1, "{name}: loop depth");
        assert_eq!(func.metrics.params, 1, "{name}: parameter count");

        assert!(
            ex.funcs.iter().any(|x| x.name == f.caller),
            "{name}: no caller `{}`", f.caller
        );
        assert!(
            ex.refs.iter().any(|r| r.caller == f.caller && r.target_name == f.func),
            "{name}: `{}` -> `{}` unresolved", f.caller, f.func
        );
        assert!(
            ex.consts.iter().any(|c| c.name == f.konst),
            "{name}: no const `{}` in {:?}", f.konst,
            ex.consts.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        assert!(
            ex.types.iter().any(|t| t.name == f.ty),
            "{name}: no type `{}` in {:?}", f.ty,
            ex.types.iter().map(|t| &t.name).collect::<Vec<_>>()
        );
        assert!(
            ex.imports.iter().any(|i| i.module == f.import),
            "{name}: no import `{}` in {:?}", f.import,
            ex.imports.iter().map(|i| &i.module).collect::<Vec<_>>()
        );
        match f.module {
            Some(m) => assert!(ex.modules.iter().any(|x| x == m), "{name}: no module `{m}`"),
            None => assert!(ex.modules.is_empty(), "{name}: unexpected modules"),
        }
    }
}

#[test]
fn a_proto_schema_indexes_messages_enums_and_rpcs() {
    let src = "syntax = \"proto3\";\n\
               package acme.billing.v1;\n\
               import \"google/protobuf/timestamp.proto\";\n\
               import public \"acme/common.proto\";\n\
               message Invoice {\n\
               \x20   google.protobuf.Timestamp created = 1;\n\
               \x20   message LineItem { string sku = 1; }\n\
               }\n\
               enum Status { STATUS_UNSPECIFIED = 0; PAID = 1; }\n\
               service Billing {\n\
               \x20   // creates one\n\
               \x20   rpc Create(CreateRequest) returns (Invoice);\n\
               \x20   rpc Watch(stream WatchRequest) returns (stream Invoice);\n\
               }\n";
    let ex = extract(Language::Proto, src).unwrap();
    let types: Vec<(&str, &str)> =
        ex.types.iter().map(|t| (t.name.as_str(), t.kind.as_str())).collect();
    assert_eq!(
        types,
        vec![
            ("Invoice", "struct"),
            ("LineItem", "struct"),
            ("Status", "enum"),
            ("Billing", "interface"),
        ]
    );
    assert_eq!(ex.modules, vec!["acme.billing.v1".to_string()]);
    let consts: Vec<(&str, Option<&str>)> =
        ex.consts.iter().map(|c| (c.name.as_str(), c.ty.as_deref())).collect();
    assert_eq!(consts, vec![("STATUS_UNSPECIFIED", Some("Status")), ("PAID", Some("Status"))]);

    // an rpc is a method of its service, taking its request and returning
    // its response - `stream` is a modifier, not part of either type
    let create = ex.funcs.iter().find(|f| f.name == "Create").unwrap();
    assert_eq!(create.owner.as_deref(), Some("Billing"));
    assert_eq!(create.param_types, vec!["CreateRequest".to_string()]);
    assert_eq!(create.ret.as_deref(), Some("Invoice"));
    assert_eq!(create.comment.as_deref(), Some("creates one"));
    let watch = ex.funcs.iter().find(|f| f.name == "Watch").unwrap();
    assert_eq!(watch.param_types, vec!["WatchRequest".to_string()]);
    assert_eq!(watch.ret.as_deref(), Some("Invoice"));

    let imports: Vec<(&str, bool)> =
        ex.imports.iter().map(|i| (i.module.as_str(), i.reexport)).collect();
    assert_eq!(
        imports,
        vec![("google/protobuf/timestamp.proto", false), ("acme/common.proto", true)]
    );
    // a qualified field type is a use of that type
    assert!(
        ex.uses.iter().any(|u| u.name == "Timestamp"
            && u.qualifier.as_deref() == Some("google.protobuf")),
        "{:?}", ex.uses.iter().map(|u| &u.name).collect::<Vec<_>>()
    );
}

#[test]
fn rust_extraction() {
    let src = "const MAX: usize = 10;\n\
               // Doc summary.\n\
               // second line.\n\
               fn helper(x: i32) -> i32 { x + 1 }\n\
               fn run() { let _ = helper(MAX as i32); }\n";
    let ex = extract(Language::Rust, src).unwrap();

    assert_eq!(ex.consts.len(), 1);
    assert_eq!(ex.consts[0].name, "MAX");
    assert_eq!(ex.consts[0].ty.as_deref(), Some("usize"));

    let helper = ex.funcs.iter().find(|f| f.name == "helper").unwrap();
    assert_eq!(helper.ret.as_deref(), Some("i32"));
    // The summary (first) line of a multi-line doc comment is used.
    assert_eq!(helper.comment.as_deref(), Some("Doc summary."));

    assert!(ex
        .refs
        .iter()
        .any(|r| r.caller == "run" && r.target_name == "helper"));
}

#[test]
fn go_const_block_and_call() {
    let src = "package main\n\
               const Version string = \"1.0\"\n\
               func greet(n string) string { return n }\n\
               func main() { greet(Version) }\n";
    let ex = extract(Language::Go, src).unwrap();
    assert!(ex.consts.iter().any(|c| c.name == "Version"));
    assert!(ex
        .refs
        .iter()
        .any(|r| r.caller == "main" && r.target_name == "greet"));
}

#[test]
fn cpp_extraction() {
    let src = "const double PI = 3.14159;\n\
               constexpr int SIDES = 4;\n\
               int plain = 7;\n\
               // Square a number.\n\
               int square(int x) { return x * x; }\n\
               int run() { return square(SIDES); }\n";
    let ex = extract(Language::Cpp, src).unwrap();

    // const / constexpr are consts; a plain (non-const) int is not.
    assert!(ex.consts.iter().any(|c| c.name == "PI"
        && c.ty.as_deref() == Some("double")));
    assert!(ex.consts.iter().any(|c| c.name == "SIDES"));
    assert!(!ex.consts.iter().any(|c| c.name == "plain"));

    let square = ex.funcs.iter().find(|f| f.name == "square").unwrap();
    assert_eq!(square.ret.as_deref(), Some("int"));
    assert_eq!(square.comment.as_deref(), Some("Square a number."));

    assert!(ex
        .refs
        .iter()
        .any(|r| r.caller == "run" && r.target_name == "square"));
}
