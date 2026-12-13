use crate::languages::Language;
use crate::model::{
    CallSite, Const, FieldDef, Func, FuncMetrics, Import, Label, MethodSig, Note, Ref, Super, TypeDef, Visibility,
};
use crate::ty::{Ty, TyExpr};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use tree_sitter::{Node, Parser};

mod bindings;
mod calls;
mod consts;
mod funcs;
mod helpers;
mod imports;
mod infer;
mod marks;
mod metrics;
mod notes;
mod scopes;
mod skips;
mod supers;
mod types;
#[cfg(test)]
mod tests;

pub use metrics::loop_label;
pub use skips::{has_skip_directive, ignore_skips, skips_ignored};
pub use types::normalize_type;
pub(crate) use funcs::BDD_REGISTRARS;

// what the walk below calls, and what the submodules share with each other -
// each one reads the rest through `use super::*`
use calls::{callee_node, classify_call, construct_site, loose_call, loose_name, maybe_use, scan_macro_tokens};
use consts::{const_eligible, extract_consts, extract_odin_enum, extract_ts_enum, extract_variant, is_shouting_snek};
use funcs::{bdd_test_label, extract_func, param_pairs};
use helpers::{first_child_of_kind, last_line, oneline, pos, strip_comment, text, truncate};
use imports::extract_import;
use marks::{catch_test_label, cpp_test_macro, head_line, label_span, marked_test, rust_cfg_test, zig_test_name};
use metrics::measure;
use notes::maybe_note;
use scopes::{cpp_function_declarator, cpp_qualified_owner, func_owner, type_def_name, type_scope};
use skips::{apply_skips, maybe_skips};
use bindings::{bind_signature, declared, member_assignment, opens_frame, scoped, type_shape};
use infer::{expr_ty, macro_receiver, member_parts, receiver_of, written};
use types::{constructed_type, is_inferred};

// `CallSite::caller` for a call that sits outside any function
pub const TOP_LEVEL: &str = "<top>";

// everything one parse yields - nothing in it depends on the path, so `parse_cache` keys it on content
#[derive(Serialize, Deserialize)]
pub struct Extracted {
    pub consts: Vec<Const>,
    pub funcs: Vec<Func>,
    pub refs: Vec<Ref>,
    pub notes: Vec<Note>,
    // every call site in loose (name + qualifier) form, for `changes`
    pub calls: Vec<CallSite>,
    // qualified constant-like usages that are not calls (enum variants,
    // module consts, scoped types), same loose form
    pub uses: Vec<CallSite>,
    // import/use/include statements in loose textual form
    pub imports: Vec<Import>,
    // named type definitions, for `changes`'s type-directed resolution
    pub types: Vec<TypeDef>,
    // module identities declared here (go `package`, c++ `namespace`, rust `mod`)
    pub modules: Vec<String>,
    // line spans a `ccc:skip` withdrew: nothing in them is indexed, so a
    // lookup that misses has to say so rather than report absence
    pub withdrawn: Vec<(usize, usize)>,
    // where a type is built without a call - a struct literal, a `new` - so a
    // type that is never called is still found where it is constructed
    pub constructs: Vec<CallSite>,
    // tests registered by title (`it("charges", ..)`, catch2 `TEST_CASE`), with the lines each spans: an
    // edit inside one is an edit to that test, though it lands in no definition
    #[serde(default)]
    pub labels: Vec<Label>,
    // what each type is declared to extend or implement
    #[serde(default)]
    pub supers: Vec<Super>,
}

enum CallKind {
    Free(String),
    Method { ty: String, name: String },
}

struct RawCall {
    caller: String,
    call_line: usize,
    kind: CallKind,
    // type body the call sits in
    in_type: Option<String>,
}

// a definition a call can resolve to: its name token's line and column, and what it returns
type Target = (usize, usize, Option<String>);

enum Scope {
    Func(String),
    // `recv` used to recognise self-calls
    Type { name: String, recv: Option<String> },
}

// the roles a node kind plays in the walk, one bit each
const FUNC: u16 = 1;
const CONST: u16 = 1 << 1;
const CALL: u16 = 1 << 2;
const USE: u16 = 1 << 3;
const VARIANT: u16 = 1 << 4;
const IMPORT: u16 = 1 << 5;
const COMMENT: u16 = 1 << 6;
const MODULE: u16 = 1 << 7;
const LOOP: u16 = 1 << 8;
const BRANCH: u16 = 1 << 9;
const GUARD: u16 = 1 << 10;
const DECLARATION: u16 = 1 << 11;

// local declarations `bindings::declared` reads a type off, in any grammar
const DECLARATION_KINDS: &[&str] = &[
    "let_declaration",       // rust
    "short_var_declaration", // go `x := ...`
    "var_spec",              // go `var x T`
    "const_spec",
    "variable_declarator", // js/ts
    "declaration",         // c++
    "field_declaration",
    "assignment",           // python `f = Fees()`, `f: Fees = ...`
    "variable_declaration", // c# locals and fields (`var f = new Fees()`), zig `var f: Fees`
];

// each node kind's roles by numeric kind id - built once per grammar from the `languages` name lists
struct Kinds {
    roles: Vec<u16>,
    // the label `type_kinds` gives a type definition's kind
    type_def: Vec<Option<&'static str>>,
    // the field `construct_kinds` names a construction's type by
    construct: Vec<Option<&'static str>>,
}

impl Kinds {
    fn of(lang: Language) -> &'static Kinds {
        static TABLES: OnceLock<Vec<Kinds>> = OnceLock::new();
        let tables = TABLES.get_or_init(|| Language::ALL.iter().map(|&l| Kinds::build(l)).collect());
        &tables[Language::ALL.iter().position(|&l| l == lang).unwrap_or(0)]
    }

    fn build(lang: Language) -> Kinds {
        let ts = lang.ts_language();
        let n = ts.node_kind_count();
        let lists: [(u16, &[&str]); 12] = [
            (FUNC, lang.func_kinds()),
            (CONST, lang.const_kinds()),
            (CALL, lang.call_kinds()),
            (USE, lang.use_kinds()),
            (VARIANT, lang.variant_kinds()),
            (IMPORT, lang.import_kinds()),
            (COMMENT, lang.comment_kinds()),
            (MODULE, lang.module_kinds()),
            (LOOP, lang.loop_kinds()),
            (BRANCH, lang.branch_kinds()),
            (GUARD, lang.guard_kinds()),
            (DECLARATION, DECLARATION_KINDS),
        ];
        let mut kinds = Kinds {
            roles: vec![0; n],
            type_def: vec![None; n],
            construct: vec![None; n],
        };
        for id in 0..n {
            let Some(name) = ts.node_kind_for_id(id as u16) else { continue };
            for (role, names) in lists {
                if names.contains(&name) {
                    kinds.roles[id] |= role;
                }
            }
            kinds.type_def[id] = lang.type_kinds().iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
            kinds.construct[id] = lang.construct_kinds().iter().find(|(k, _)| *k == name).map(|(_, f)| *f);
        }
        kinds
    }

    // an error node's id lies past the grammar's kinds - no role
    fn role(&self, id: u16) -> u16 {
        self.roles.get(usize::from(id)).copied().unwrap_or(0)
    }

    fn type_def(&self, id: u16) -> Option<&'static str> {
        self.type_def.get(usize::from(id)).copied().flatten()
    }

    fn construct(&self, id: u16) -> Option<&'static str> {
        self.construct.get(usize::from(id)).copied().flatten()
    }
}

// one lexical scope's names, and the generic parameters it declares with their bounds
#[derive(Default)]
struct Frame {
    vars: HashMap<String, TyExpr>,
    bounds: Vec<(String, Ty)>,
}

// one function's measurements, taken as the walk passes through its body
struct Measure {
    // where the definition sits in `Ctx::funcs`
    func: usize,
    name: String,
    // loop and guard depth at the definition - depths count from the function, not the file
    loops_above: usize,
    guards_above: usize,
    metrics: FuncMetrics,
}

struct Ctx<'a> {
    lang: Language,
    kinds: &'static Kinds,
    src: &'a str,
    consts: Vec<Const>,
    funcs: Vec<Func>,
    notes: Vec<Note>,
    calls: Vec<RawCall>,
    // every call in loose form (superset of `calls`), kept for `changes`
    loose_calls: Vec<CallSite>,
    // qualified non-call usages, same loose form
    uses: Vec<CallSite>,
    // struct literals and `new` expressions, same loose form
    constructs: Vec<CallSite>,
    // import/use/include statements
    imports: Vec<Import>,
    types: Vec<TypeDef>,
    modules: Vec<String>,
    // 1-based lines of `ccc:skip` directives, resolved after the walk
    skips: Vec<usize>,
    // the function spans those directives withdrew
    withdrawn: Vec<(usize, usize)>,
    // tests registered by title, as the walk meets them
    labels: Vec<Label>,
    supers: Vec<Super>,
    // what each name in scope holds, one frame per lexical scope - a function, a block, a loop, a closure. Lets a
    // method call be attributed to its receiver's type instead of guessed at from the method name alone.
    type_env: Vec<Frame>,
    // what a call can name in this file, each with every definition answering to it in definition order:
    // overloads and `#[cfg]` variants share a key, and a call to one of those is not a call to the first
    free_index: HashMap<String, Vec<Target>>,
    method_index: HashMap<(String, String), Vec<Target>>,
    scope_stack: Vec<Scope>,
    // > 0 while inside a test scope: a Rust `mod tests`-style container or a
    // BDD test-registration callback (`test("...", () => { ... })`)
    test_mod_depth: usize,
    // > 0 while inside an import/use/include declaration
    import_depth: usize,
    // names of enclosing Python Enum-subclass definitions; members are
    // const-like definitions typed by the innermost one
    enum_types: Vec<String>,
    // a measurement per enclosing function, innermost last - each node counts toward all of them
    measuring: Vec<Measure>,
    // loops and resource guards the walk is inside, counted from the root
    loop_depth: usize,
    guard_depth: usize,
}

impl Ctx<'_> {
    // nearest enclosing function name for caller attribution
    fn caller(&self) -> String {
        self.scope_stack
            .iter()
            .rev()
            .find_map(|s| match s {
                Scope::Func(n) => Some(n.clone()),
                _ => None,
            })
            .unwrap_or_else(|| TOP_LEVEL.to_string())
    }

    // what a name holds, searching the innermost scope outwards
    fn type_of(&self, var: &str) -> Option<TyExpr> {
        self.type_env.iter().rev().find_map(|f| f.vars.get(var).cloned())
    }

    fn bind(&mut self, var: String, ty: TyExpr) {
        if let Some(frame) = self.type_env.last_mut() {
            if !var.is_empty() && var != "_" {
                frame.vars.insert(var, ty);
            }
        }
    }

    // the bound a generic parameter in scope is declared with
    fn bound_of(&self, param: &str) -> Option<&Ty> {
        self.type_env.iter().rev().find_map(|f| f.bounds.iter().find(|(p, _)| p == param).map(|(_, t)| t))
    }

    // nearest enclosing type scope (its name and receiver token) used to
    // resolve self-calls to a method of that type
    fn current_type(&self) -> Option<(String, Option<String>)> {
        self.scope_stack.iter().rev().find_map(|s| match s {
            Scope::Type { name, recv } => Some((name.clone(), recv.clone())),
            _ => None,
        })
    }

    fn in_function(&self) -> bool {
        self.scope_stack.iter().any(|s| matches!(s, Scope::Func(_)))
    }

    fn in_type(&self) -> bool {
        self.scope_stack
            .iter()
            .any(|s| matches!(s, Scope::Type { .. }))
    }
}

// parse `src` as `lang` and extract its symbols returns `None` if the source
// cannot be parsed at all, or a `ccc:skip` withdraws the whole file
pub fn extract(lang: Language, src: &str) -> Option<Extracted> {
    extract_with(lang, src, !skips_ignored())
}

// `extract` with the `ccc:skip` decision made by the caller rather than the
// process switch - a marker is honoured or read as a plain comment
pub fn extract_with(lang: Language, src: &str, honour_skips: bool) -> Option<Extracted> {
    let mut parser = Parser::new();
    parser.set_language(&lang.ts_language()).ok()?;
    let tree = parser.parse(src, None)?;

    let mut ctx = Ctx {
        lang,
        kinds: Kinds::of(lang),
        src,
        consts: Vec::new(),
        funcs: Vec::new(),
        notes: Vec::new(),
        calls: Vec::new(),
        loose_calls: Vec::new(),
        uses: Vec::new(),
        constructs: Vec::new(),
        imports: Vec::new(),
        types: Vec::new(),
        modules: Vec::new(),
        type_env: vec![Frame::default()],
        free_index: HashMap::new(),
        method_index: HashMap::new(),
        skips: Vec::new(),
        withdrawn: Vec::new(),
        labels: Vec::new(),
        supers: Vec::new(),
        scope_stack: Vec::new(),
        test_mod_depth: 0,
        import_depth: 0,
        enum_types: Vec::new(),
        measuring: Vec::new(),
        loop_depth: 0,
        guard_depth: 0,
    };
    visit(tree.root_node(), &mut ctx);

    // Honour `ccc:skip` before anything is derived from the walk: a marker on
    // a function removes that function, any other placement withdraws the
    // whole file - which reports the same `None` as an unparseable file, so
    // every consumer already handles it.
    if honour_skips && !apply_skips(&mut ctx) {
        return None;
    }

    // Resolve calls to same-file definitions. A key the file defines once is the call's target; a key it
    // defines more than once is a call to one of them that the source cannot settle, so every one is named
    // and each is marked `ambiguous` - never the first one standing in for the rest.
    let mut refs = Vec::new();
    for c in &ctx.calls {
        let (name, targets) = match &c.kind {
            // An unqualified call inside a class body means that class's own
            // method in C++, C# and Zig - shadowing a free function of the same name
            CallKind::Free(name) => {
                let sibling = c
                    .in_type
                    .as_ref()
                    .filter(|_| lang.implicit_member_scope())
                    .and_then(|ty| ctx.method_index.get(&(ty.clone(), name.clone())));
                (name, sibling.or_else(|| ctx.free_index.get(name)))
            }
            CallKind::Method { ty, name } => (name, ctx.method_index.get(&(ty.clone(), name.clone()))),
        };
        let targets = targets.map(Vec::as_slice).unwrap_or_default();
        for (line, col, ret) in targets {
            refs.push(Ref {
                caller: c.caller.clone(),
                call_line: c.call_line,
                target_line: *line,
                target_col: *col,
                target_name: name.clone(),
                target_ret: ret.clone(),
                ambiguous: targets.len() > 1,
            });
        }
    }
    // deterministic order + dedupe identical call sites
    refs.sort_by(|a, b| {
        (a.call_line, &a.caller, &a.target_name, a.target_line, a.target_col)
            .cmp(&(b.call_line, &b.caller, &b.target_name, b.target_line, b.target_col))
    });
    refs.dedup_by(|a, b| {
        a.call_line == b.call_line
            && a.caller == b.caller
            && a.target_name == b.target_name
            && a.target_line == b.target_line
            && a.target_col == b.target_col
    });

    ctx.funcs.sort_by_key(|f| (f.line, f.col));
    ctx.consts.sort_by_key(|c| c.line);
    ctx.notes.sort_by_key(|n| n.line);
    ctx.loose_calls
        .sort_by(|a, b| (a.line, &a.name).cmp(&(b.line, &b.name)));
    ctx.uses
        .sort_by(|a, b| (a.line, &a.name).cmp(&(b.line, &b.name)));
    ctx.constructs
        .sort_by(|a, b| (a.line, &a.name).cmp(&(b.line, &b.name)));
    ctx.imports.sort_by_key(|i| i.line);
    ctx.labels.sort_by(|a, b| (a.start_line, a.end_line, &a.name).cmp(&(b.start_line, b.end_line, &b.name)));

    Some(Extracted {
        consts: ctx.consts,
        funcs: ctx.funcs,
        refs,
        notes: ctx.notes,
        calls: ctx.loose_calls,
        types: ctx.types,
        modules: ctx.modules,
        uses: ctx.uses,
        imports: ctx.imports,
        withdrawn: ctx.withdrawn,
        constructs: ctx.constructs,
        labels: ctx.labels,
        supers: ctx.supers,
    })
}

fn visit(node: Node, ctx: &mut Ctx) {
    let kind = node.kind();
    let id = node.kind_id();
    let role = ctx.kinds.role(id);
    let lang = ctx.lang;
    let mut pushed = 0usize;
    let measured = ctx.measuring.len();

    // rust unit tests conventionally live in an inline `mod tests`; track it so
    // call sites inside are flagged as test context for `changes`
    let test_mod = lang == Language::Rust
        && kind == "mod_item"
        && node
            .child_by_field_name("name")
            .map(|n| text(n, ctx.src).to_ascii_lowercase().contains("test"))
            .unwrap_or(false);
    // BDD suites name their tests with a string, not an identifier
    // (`test("charge", () => { ... })`) - the callback is the test body, so it
    // is a test scope whose "name" is that label.
    let bdd_label = bdd_test_label(node, kind, ctx);
    // a test the language marks on the definition (`#[test]`, `[Fact]`, `@(test)`, zig `test`,
    // gtest `TEST(..)`), and the block after a catch2 registration, named by its title
    let marked = role & FUNC != 0 && marked_test(node, kind, ctx);
    let catch_label = catch_test_label(node, kind, ctx);
    // anything `#[cfg(test)]` - a helper, a block inside a function, a module not called `tests`
    let cfg_test = lang == Language::Rust && kind != "attribute_item" && rust_cfg_test(node, ctx);
    let test_scope = test_mod || cfg_test || bdd_label.is_some() || marked || catch_label.is_some();
    if test_scope {
        ctx.test_mod_depth += 1;
    }
    let import = role & IMPORT != 0;
    if import {
        if ctx.import_depth == 0 {
            extract_import(node, ctx);
        }
        ctx.import_depth += 1;
    }
    // `class Color(Enum):` members inside are variant declarations
    let py_enum = lang == Language::Python
        && kind == "class_definition"
        && node
            .child_by_field_name("superclasses")
            .map(|s| {
                text(s, ctx.src)
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|seg| {
                        matches!(seg, "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag")
                    })
            })
            .unwrap_or(false);
    if py_enum {
        let name = node
            .child_by_field_name("name")
            .map(|n| oneline(text(n, ctx.src)))
            .unwrap_or_default();
        ctx.enum_types.push(name);
    }
    // type definitions and module identities are indexed independently of the
    // dispatch below, because several of their node kinds (a Rust `trait_item`,
    // a C++ `class_specifier`, a TS `class_declaration`) are also type scopes
    // and would otherwise be swallowed by that branch
    if let Some(kind) = ctx.kinds.type_def(id) {
        if let Some(name) = type_def_name(node, ctx) {
            let (params, fields, alias_of) = type_shape(node, ctx);
            // a go `type Store interface { .. }`: what it asks of a type, which says nothing of it
            let (kind, methods) = supers::go_interface(node, &params, ctx).unwrap_or((kind, Vec::new()));
            ctx.types.push(TypeDef {
                line: pos(node).0,
                head_line: head_line(node, ctx),
                end_line: last_line(node),
                name: oneline(text(name, ctx.src)),
                kind: kind.to_string(),
                params,
                fields,
                alias_of,
                methods,
            });
        }
    }
    let declared_supers = supers::supers(node, ctx);
    ctx.supers.extend(declared_supers);
    // A test scope is a module the language recognises but not one the project
    // is built out of
    if role & MODULE != 0 && ctx.test_mod_depth == 0 {
        // a go `package_clause` has no `name` field; its identifier child is it
        let name = node
            .child_by_field_name("name")
            .or_else(|| node.named_child(0))
            .map(|n| oneline(text(n, ctx.src)));
        // `declare module "pkg"` names an external package's types, not a
        // module this project defines - its name arrives quoted, which is the
        // tell
        let local = |n: &String| !n.is_empty() && !n.starts_with('"') && !n.starts_with('\'');
        if let Some(name) = name.filter(local) {
            if !ctx.modules.contains(&name) {
                ctx.modules.push(name);
            }
        }
    }
    // a statement's bindings take effect once it is done; a loop's, a pattern's, a closure's hold in its body
    let pending = if role & DECLARATION != 0 { declared(node, ctx) } else { Vec::new() };
    let mut inner = scoped(node, ctx);
    // `self.store = Store()` in a method: a field of the type, where the type itself does not declare it
    if let Some(field) = member_assignment(node, ctx) {
        let own = ctx.current_type().map(|(name, _)| normalize_type(&name));
        if let Some(def) = own.and_then(|own| ctx.types.iter_mut().rev().find(|t| t.name == own)) {
            if !def.fields.iter().any(|f| f.name == field.name && matches!(f.ty, TyExpr::Is(_))) {
                def.fields.push(field);
            }
        }
    }

    if let Some((name, recv)) = type_scope(node, kind, ctx) {
        ctx.scope_stack.push(Scope::Type { name, recv });
        pushed += 1;
    } else if role & FUNC != 0 {
        if let Some(mut func) = extract_func(node, ctx) {
            func.test = marked;
            let owner = func_owner(node, ctx);
            let entry = (func.line, func.col, func.ret.clone());
            match &owner {
                Some((ty, _)) => {
                    ctx.method_index
                        .entry((ty.clone(), func.name.clone()))
                        .or_default()
                        .push(entry);
                }
                None => {
                    ctx.free_index.entry(func.name.clone()).or_default().push(entry);
                }
            }
            let name = func.name.clone();
            // the body is measured on the walk's way through it, in `measure`
            ctx.measuring.push(Measure {
                func: ctx.funcs.len(),
                name: name.clone(),
                loops_above: ctx.loop_depth,
                guards_above: ctx.guard_depth,
                metrics: std::mem::take(&mut func.metrics),
            });
            ctx.funcs.push(func);
            // go has to be special, methods carry their receiver on the definition rather than
            // nesting inside a type node ugh...
            if lang == Language::Go && kind == "method_declaration" {
                if let Some((ty, recv)) = owner {
                    ctx.scope_stack.push(Scope::Type { name: ty, recv });
                    pushed += 1;
                }
            } else if lang == Language::Cpp {
                // out-of-line `Class::method` bodies aren't nested in the class,
                // so push its type scope to resolve `this->` calls within.
                if let Some((ty, recv)) = cpp_qualified_owner(node, ctx) {
                    ctx.scope_stack.push(Scope::Type { name: ty, recv });
                    pushed += 1;
                }
            }
            ctx.scope_stack.push(Scope::Func(name));
            pushed += 1;
        } else if let Some(label) = &bdd_label {
            // anonymous callback, but the suite gave it a name - and spans from `it(` to its closing brace
            let registration = node.parent().and_then(|args| args.parent());
            ctx.labels.push(label_span(label, node, registration));
            ctx.scope_stack.push(Scope::Func(label.clone()));
            pushed += 1;
        }
    } else if role & CONST != 0 {
        // python Enum members live in a class body, which const_eligible
        // rejects - admit them when directly inside an Enum subclass
        let py_enum_member =
            lang == Language::Python && !ctx.enum_types.is_empty() && !ctx.in_function();
        if const_eligible(ctx) || py_enum_member {
            extract_consts(node, ctx);
        }
    } else if role & VARIANT != 0 {
        if !ctx.in_function() {
            extract_variant(node, ctx);
        }
    } else if matches!(lang, Language::TypeScript | Language::Tsx) && kind == "enum_declaration" {
        if !ctx.in_function() {
            extract_ts_enum(node, ctx);
        }
    } else if lang == Language::Odin && kind == "enum_declaration" {
        if !ctx.in_function() {
            extract_odin_enum(node, ctx);
        }
    } else if role & CALL != 0 {
        if let Some(call) = classify_call(node, ctx) {
            ctx.calls.push(call);
        }
        // independently record the loose form (kept even when the precise
        // classifier declines) - `changes` matches these across services
        if let Some(site) = loose_call(node, ctx) {
            ctx.loose_calls.push(site);
        }
    } else if let Some(field) = ctx.kinds.construct(id) {
        if let Some(site) = construct_site(node, field, ctx) {
            ctx.constructs.push(site);
        }
    } else if role & COMMENT != 0 {
        maybe_note(node, ctx);
        maybe_skips(node, ctx);
    } else if lang == Language::Rust && kind == "token_tree" {
        // macro bodies (`assert_eq!(charge(1), 31)`) are token trees, not
        // expressions - approximate the calls inside so `changes` sees them
        scan_macro_tokens(node, ctx);
    } else if role & USE != 0 {
        maybe_use(node, ctx);
    }

    // the block after a catch2 registration is the test, so calls in it are made by that test
    if let Some(label) = &catch_label {
        ctx.labels.push(label_span(label, node, node.prev_named_sibling()));
        ctx.scope_stack.push(Scope::Func(label.clone()));
        pushed += 1;
    }

    // a guard covers the node itself - a loop only what it repeats
    let guard = role & GUARD != 0;
    let looped = role & LOOP != 0;
    ctx.guard_depth += usize::from(guard);
    measure(node, kind, role, ctx);
    ctx.loop_depth += usize::from(looped);

    // one type-environment frame per scope, so a `let x: T` in an inner block
    // cannot leak its binding out to the enclosing function
    let frame = pushed > 0 || inner.is_some() || opens_frame(lang, kind);
    if frame {
        ctx.type_env.push(Frame::default());
        if role & FUNC != 0 {
            bind_signature(node, ctx);
        }
    }
    let bind_all = |binds: Vec<(String, TyExpr)>, ctx: &mut Ctx| {
        for (name, ty) in binds {
            ctx.bind(name, ty);
        }
    };
    if inner.as_ref().is_some_and(|s| s.body.is_none()) {
        bind_all(inner.take().map(|s| s.binds).unwrap_or_default(), ctx);
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if inner.as_ref().is_some_and(|s| s.body == Some(child.id())) {
            bind_all(inner.take().map(|s| s.binds).unwrap_or_default(), ctx);
        }
        visit(child, ctx);
    }
    if frame {
        ctx.type_env.pop();
    }
    bind_all(pending, ctx);
    ctx.loop_depth -= usize::from(looped);
    ctx.guard_depth -= usize::from(guard);
    // the whole body has been walked - its measurements are complete
    if ctx.measuring.len() > measured {
        if let Some(mut m) = ctx.measuring.pop() {
            m.metrics.loops.sort_by_key(|l| l.line);
            m.metrics.resources.sort_by_key(|r| r.line);
            ctx.funcs[m.func].metrics = m.metrics;
        }
    }
    for _ in 0..pushed {
        ctx.scope_stack.pop();
    }
    if test_scope {
        ctx.test_mod_depth -= 1;
    }
    if import {
        ctx.import_depth -= 1;
    }
    if py_enum {
        ctx.enum_types.pop();
    }
}
