use crate::languages::Language;
use crate::ty::{Ty, TyExpr};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// module/file-level constant or static binding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Const {
    pub line: usize, // 1-based
    // the last line of the declaration, so an edit inside a multi-line value is an edit to it. 0 in a map
    // written before it was recorded: read it through `Const::span`
    #[serde(default)]
    pub end_line: usize,
    pub name: String,
    pub ty: Option<String>,
}

impl Const {
    // first and last line, whatever wrote the map
    pub fn span(&self) -> (usize, usize) {
        (self.line, self.end_line.max(self.line))
    }
}

// named type definition `struct`/`enum`/`class`/`interface`/`trait`/alias.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeDef {
    pub line: usize,
    // the definition's first line counting the attributes written on it (`#[derive(..)]`), and its last.
    // 0 in a map written before they were recorded: read them through `TypeDef::span`
    #[serde(default)]
    pub head_line: usize,
    #[serde(default)]
    pub end_line: usize,
    pub name: String,
    pub kind: String, // struct | enum | class | interface | constraint | trait | alias | union | protocol
    // the type parameters it is declared with, in order - the `T` of `struct Repo<T>` - which a use of it
    // (`Repo<Fees>`) gives types to
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    // what a value of it holds, by name: each field with the type it is declared with or, where the language
    // declares none (python's `self.store = Store()`), assigned
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldDef>,
    // what an alias stands for - `Result<T, Error>` for `type Result<T> = Result<T, Error>`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_of: Option<Ty>,
    // the methods a go interface asks for: a type that has every one of them satisfies it, whether it says so or
    // not. A go interface that lists types (`interface{ ~int | ~string }`) is a `constraint`, and asks for none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<MethodSig>,
}

// one method an interface asks for, and what it takes and hands back - see `Func::sig`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodSig {
    pub name: String,
    pub sig: String,
}

// `impl Store for Mem`, `class Mem extends Base implements Store`, `class Mem : IStore`, `class Mem(Base)`, a go
// struct embedding `Base`: a value of `ty` answers to the methods of `of` it does not define itself, and a value
// known only as an `of` may be a `ty`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Super {
    pub ty: String,
    pub of: String,
}

// one field of a type: its name, and where its type is written
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub ty: TyExpr,
}

impl TypeDef {
    // first line (attributes included) and last line, whatever wrote the map
    pub fn span(&self) -> (usize, usize) {
        let head = if self.head_line == 0 { self.line } else { self.head_line.min(self.line) };
        (head, self.end_line.max(self.line))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopInfo {
    pub line: usize,
    pub kind: String, // for | while | do | loop | comprehension
    pub depth: usize,
    pub trip: Option<usize>,
}

// a call that acquires or releases a resource, for the leak heuristic.
#[derive(Debug, Clone, Serialize)]
pub struct ResourceOp {
    pub line: usize,
    pub name: String,
    pub pair: &'static str,
    pub acquire: bool,
    // inside a `with`/`defer`, so the release is automatic
    pub guarded: bool,
}

// a stored `ResourceOp` - its pair must name an acquire a language table holds, or the file is parsed afresh
#[derive(Deserialize)]
struct StoredOp {
    line: usize,
    name: String,
    pair: String,
    acquire: bool,
    guarded: bool,
}

impl<'de> Deserialize<'de> for ResourceOp {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let op = StoredOp::deserialize(d)?;
        let pair = Language::ALL
            .iter()
            .flat_map(|l| l.resource_pairs())
            .map(|(acquire, _)| *acquire)
            .find(|acquire| *acquire == op.pair)
            .ok_or_else(|| serde::de::Error::custom(format!("no language pairs `{}`", op.pair)))?;
        Ok(ResourceOp { line: op.line, name: op.name, pair, acquire: op.acquire, guarded: op.guarded })
    }
}

// structural measurements of one function body.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FuncMetrics {
    pub body_lines: usize,
    pub params: usize,
    pub branches: usize,
    pub nodes: usize,
    pub loops: Vec<LoopInfo>,
    pub resources: Vec<ResourceOp>,
    // the function calls itself by name
    pub recursive: bool,
}

impl FuncMetrics {
    // cyclomatic-style score: one path, plus one per decision point and loop
    pub fn complexity(&self) -> usize {
        1 + self.branches + self.loops.len()
    }

    pub fn max_loop_depth(&self) -> usize {
        self.loops.iter().map(|l| l.depth).max().unwrap_or(0)
    }

    // `complexity` on a 1-10 scale, for anything that has to *show* it rather
    // than rank by it, the usual cyclomatic risk advice
    pub fn complexity_score(&self) -> u8 {
        match self.complexity() {
            0..=1 => 1,
            2 => 2,
            3 => 3,
            4..=5 => 4,
            6..=7 => 5,
            8..=10 => 6,
            11..=15 => 7,
            16..=20 => 8,
            21..=30 => 9,
            _ => 10,
        }
    }
}

// function / method definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Func {
    pub line: usize, // 1-based (position of the name token)
    pub col: usize,  // 1-based
    pub name: String,
    pub ret: Option<String>,
    pub comment: Option<String>, // preceding doc / inline comment, one line
    pub start_line: usize,
    pub end_line: usize,
    // `start_line`, or earlier when decorators or attributes sit on the definition
    // (`@staticmethod`, `#[test]`): a change to one of them is a change to this function.
    // 0 in a map written before it was recorded: read it through `Func::head`
    #[serde(default)]
    pub head_line: usize,
    // true when test code: inside a test scope (a Rust `mod tests`), or marked
    // as a test by the language (`#[test]`, `[Fact]`, `@(test)`, a zig `test` block)
    pub test_ctx: bool,
    // marked as a test by the language itself - `#[test]`, `[Fact]`, `@(test)`, gtest `TEST(..)`, a zig
    // `test` block - so its runner selects it by this definition. Narrower than `test_ctx`, which a helper
    // inside a test scope holds too; `conventions::is_runnable_test` reads the languages that mark nothing.
    #[serde(default)]
    pub test: bool,
    // how far the definition can be named from, where it says so itself - see `Visibility`
    #[serde(default, skip_serializing_if = "Visibility::is_open")]
    pub visibility: Visibility,
    // the type this is a method of, when it is one (Rust `impl T`, a Go
    // receiver, a C++/TS class). Together with `name` this addresses a method
    // precisely enough to resolve a call through its receiver's type.
    pub owner: Option<String>,
    pub param_types: Vec<String>,
    pub metrics: FuncMetrics,
    // `async fn` / `async def`: a call hands back a future of `ret`, which is what the definition writes - where
    // the language writes the promise itself (TS `Promise<T>`, C# `Task<T>`) this stays false
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_async: bool,
    // a go method's parameter and result types, names and package qualifiers dropped - `(string,[]byte)(error)` -
    // which an interface's method must match for the type to have it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

// How far a definition can be named from, as the definition itself says. Only what it shows for certain narrows
// it: `Open` wherever saying more takes more than the definition - a `pub fn` in a private rust module, a TS
// function an `export { }` clause names further down. A call is never resolved to a definition its caller
// could not name (`coverage::Reach::may_name`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Open,
    // a rust function without a bare `pub` - private, `pub(crate)`, `pub(super)`: its own crate alone. One in a
    // trait, or in an impl of one, is as visible as the trait.
    Crate,
    // a go name that is not capitalised: its own package - the directory - alone
    Package,
    // a C or C++ `static` free function: the file compiling it alone, which for a header is every includer
    File,
}

impl Visibility {
    pub fn is_open(&self) -> bool {
        *self == Visibility::Open
    }
}

impl Func {
    // the first line a change to this function can sit on: its decorators and attributes included,
    // whatever wrote the map
    pub fn head(&self) -> usize {
        if self.head_line == 0 {
            self.start_line
        } else {
            self.head_line.min(self.start_line)
        }
    }
}

// a call site kept in "loose" form: every call in the file, resolved or not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallSite {
    // nearest enclosing function (`<top>` at file level)
    pub caller: String,
    pub line: usize,
    // rightmost identifier of the callee (`billing::charge` -> `charge`)
    pub name: String,
    pub qualifier: Option<String>,
    // What the call is made on, as far as the file's syntax says: a type written out, or how the value's type
    // follows from the project's definitions - a function's return type, a field's declared type, what a
    // collection holds. `coverage::Reach::receiver` settles it against the whole map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recv_type: Option<TyExpr>,
    // The callee is a member of a value - `x.f()`, `make().f()` - not a name a path reaches (`m::f()`,
    // `Type::f()`). The qualifier is then the value's own text: no word of it names a module, and only the
    // value's type (`recv_type`) says what the call reaches.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_value: bool,
    // true when the call sits inside a test scope (e.g. a Rust `mod tests`)
    pub test_ctx: bool,
}

// resolved call: `caller` (at `call_line`) invokes a function defined in the
// same file at (`target_line`, `target_col`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ref {
    pub caller: String,
    pub call_line: usize,
    pub target_line: usize,
    pub target_col: usize,
    pub target_name: String,
    pub target_ret: Option<String>,
    // The file defines what the call names more than once - overloads, `#[cfg]` variants - so this is one
    // of the definitions it may reach, not the one it does: there is one such ref per definition, and
    // nothing here says which runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous: bool,
}

// A test a suite registers by title instead of defining - a jest `it("charges")` callback, a catch2
// `TEST_CASE("charges")` block - with the lines from its registration to the end of its body. It is no
// definition: its calls carry the label as their caller, and an edit inside it lands in no function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
}

// A free-form "note" (TODO/FIXME/NOTE/...).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub line: usize,
    pub text: String,
}

// one import/use/include statement, in loose form
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Import {
    pub line: usize,
    pub module: String,
    pub names: Vec<String>,
    pub reexport: bool,
}

// everything extracted from a single source file.
#[derive(Debug, Clone)]
pub struct FileCache {
    // Path relative to the project root, e.g. `src/extract.rs`.
    pub rel_path: PathBuf,
    pub cache_name: String,
    pub display_name: String,
    pub language: Language,
    // total lines in the source file, for project-size reporting
    pub lines: usize,
    pub consts: Vec<Const>,
    pub funcs: Vec<Func>,
    pub refs: Vec<Ref>,
    pub notes: Vec<Note>,
    // all call sites (superset of `refs`), used by `changes`; not rendered
    pub calls: Vec<CallSite>,
    // qualified constant-like value usages that are not calls
    pub uses: Vec<CallSite>,
    pub imports: Vec<Import>,
    pub types: Vec<TypeDef>,
    pub modules: Vec<String>,
    // line spans `ccc:skip` withdrew from this file - unindexed, not absent
    pub withdrawn: Vec<(usize, usize)>,
    // where a type is built rather than called: a struct literal, a `new`
    pub constructs: Vec<CallSite>,
    // the tests registered by title, and the lines each spans
    pub labels: Vec<Label>,
    // what each type here is declared to extend or implement - see `Super`
    pub supers: Vec<Super>,
}

impl FileCache {
    pub fn counts(&self) -> Counts {
        Counts {
            funcs: self.funcs.len(),
            consts: self.consts.len(),
            // a call that may reach any of several definitions is one call, resolved to none of them
            refs: self.refs.iter().filter(|r| !r.ambiguous).count(),
            notes: self.notes.len(),
            mods: self.modules.len(),
            reexports: self
                .imports
                .iter()
                .filter(|i| i.reexport)
                .map(|i| i.names.len().max(1))
                .sum(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(branches: usize, loops: usize) -> FuncMetrics {
        FuncMetrics {
            branches,
            loops: (0..loops)
                .map(|_| LoopInfo { line: 1, kind: "for".into(), depth: 1, trip: None })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_complexity_band_spans_one_to_ten_and_never_leaves_the_range() {
        // a straight-line function is the floor, not zero: there is always one
        // path through it
        assert_eq!(metrics(0, 0).complexity(), 1);
        assert_eq!(metrics(0, 0).complexity_score(), 1);
        // the ordinary range keeps its resolution rather than collapsing
        assert_eq!(metrics(1, 0).complexity_score(), 2);
        assert_eq!(metrics(2, 0).complexity_score(), 3);
        assert_eq!(metrics(4, 0).complexity_score(), 4);
        assert_eq!(metrics(6, 0).complexity_score(), 5);
        assert_eq!(metrics(9, 0).complexity_score(), 6);
        // 11-20 is the "worth a second look" band
        assert_eq!(metrics(10, 0).complexity_score(), 7);
        assert_eq!(metrics(15, 0).complexity_score(), 8);
        // and 21+ is where it stops being testable in one sitting
        assert_eq!(metrics(20, 0).complexity_score(), 9);
        assert_eq!(metrics(30, 0).complexity_score(), 10);
        assert_eq!(metrics(4_000, 0).complexity_score(), 10);
        // loops count toward the same score as branches do
        assert_eq!(metrics(2, 2).complexity(), 5);
        assert_eq!(metrics(2, 2).complexity_score(), 4);
        // monotonic, and never outside 1..=10
        let mut last = 0;
        for b in 0..200 {
            let s = metrics(b, 0).complexity_score();
            assert!((1..=10).contains(&s), "{b} branches scored {s}");
            assert!(s >= last, "score went backwards at {b} branches");
            last = s;
        }
    }
}

// The per-file tally the index reports
#[derive(Debug, Clone, Copy, Default)]
pub struct Counts {
    pub funcs: usize,
    pub consts: usize,
    pub refs: usize,
    pub notes: usize,
    // submodules/namespaces this file declares (Rust `mod x;`, a Go package
    // clause, a TS `namespace`)
    pub mods: usize,
    // bindings this file re-exports rather than consumes (Rust `pub use`)
    pub reexports: usize,
}

impl Counts {
    pub fn add(&mut self, other: Counts) {
        self.funcs += other.funcs;
        self.consts += other.consts;
        self.refs += other.refs;
        self.notes += other.notes;
        self.mods += other.mods;
        self.reexports += other.reexports;
    }
}
