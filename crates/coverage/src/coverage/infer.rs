// The types the project's own definitions give a value, settled once every file is read: what a function returns,
// what a field is declared with, what a method returns with its owner's type arguments in place, what the standard
// library's containers hand back. The extractor read a `TyExpr` off one file; this is where the rest of the map
// answers it. Nothing here falls back to a name: where the definitions disagree, or say nothing, the answer is
// that the type is not known.
use super::{last_name, narrow, Reach};
use crate::languages::Language;
use crate::model::{FieldDef, FileCache};
use crate::ty::library::{self, Lib, OPAQUE};
use crate::ty::{Ty, TyExpr};
use std::collections::{BTreeMap, BTreeSet};

mod satisfy;

// Which definitions a call of a method on a value of one of the project's types runs - see `Reach::dispatch`
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Dispatch {
    // the types whose definition runs for a value of exactly the receiver's type: its own, else the nearest it
    // inherits - several where it inherits the name from more than one, and which wins is not settled here
    pub runs: Vec<String>,
    // the types declared to extend it, or that satisfy it, whose own definition runs for a value of theirs - an
    // implementation, an override, the method a go type's embedded field gives it: a value read as the receiver's
    // type may be one of them, and then that runs
    pub overrides: Vec<String>,
}

// What a call's receiver is, once every file is read
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receiver {
    // a type the project defines, by the name its methods are owned under
    Project(String),
    // a type from outside the project - the standard library's, a dependency's: a call on it leaves the project
    Outside,
    // an interface or trait from outside the project that types of the project's implement or satisfy - go's
    // `error`, rust's `io::Write`: the call runs one of theirs when the value is one of them (`Dispatch::overrides`)
    // and leaves the project otherwise
    Implemented(String),
}

struct TypeInfo {
    file: usize,
    kind: String,
    params: Vec<String>,
    fields: Vec<FieldDef>,
    alias_of: Option<Ty>,
}

struct MethodInfo {
    file: usize,
    ret: Option<String>,
    is_async: bool,
}

pub(super) struct Returned {
    file: usize,
    owner: Option<String>,
    ret: String,
    is_async: bool,
}

// Every definition a type is read from, by language family
pub(super) struct Types {
    langs: Vec<Language>,
    defs: BTreeMap<(&'static str, String), Vec<TypeInfo>>,
    methods: BTreeMap<(&'static str, String, String), Vec<MethodInfo>>,
    // every type the project defines or defines a method of - not an alias of a library type of the same name
    named: BTreeSet<(&'static str, String)>,
    // the types the project itself defines, rather than only giving methods - `impl Summary for Vec<Fee>`
    defined: BTreeSet<(&'static str, String)>,
    // the methods a trait, an interface or an extension of the project's declares: a library type may be given
    // one of them
    trait_methods: BTreeSet<(&'static str, String)>,
    // function name -> what each definition of it returns
    returns: BTreeMap<String, Vec<Returned>>,
    // the files that bring in a module's every name (`use billing::*`), where a bare call may name what no import
    // lists
    globbed: Vec<bool>,
    // what each type is declared to extend or implement - or, in go, satisfies - and the reverse
    supers: BTreeMap<(&'static str, String), BTreeSet<String>>,
    subs: BTreeMap<(&'static str, String), BTreeSet<String>>,
}

impl Types {
    pub(super) fn of(caches: &[FileCache]) -> Types {
        let mut t = Types {
            langs: caches.iter().map(|c| c.language).collect(),
            defs: BTreeMap::new(),
            methods: BTreeMap::new(),
            named: BTreeSet::new(),
            defined: BTreeSet::new(),
            trait_methods: BTreeSet::new(),
            returns: BTreeMap::new(),
            globbed: caches.iter().map(|c| c.imports.iter().any(|i| i.names.is_empty())).collect(),
            supers: BTreeMap::new(),
            subs: BTreeMap::new(),
        };
        for (fi, c) in caches.iter().enumerate() {
            let fam = c.language.family();
            for s in &c.supers {
                t.supers.entry((fam, s.ty.clone())).or_default().insert(s.of.clone());
                t.subs.entry((fam, s.of.clone())).or_default().insert(s.ty.clone());
            }
            for d in &c.types {
                // `type Result<T> = Result<T, Error>` names the library's type: a call on it is the library's
                let library_alias = d.alias_of.as_ref().is_some_and(|a| a.name == d.name);
                if !library_alias {
                    t.named.insert((fam, d.name.clone()));
                    t.defined.insert((fam, d.name.clone()));
                }
                t.defs.entry((fam, d.name.clone())).or_default().push(TypeInfo {
                    file: fi,
                    kind: d.kind.clone(),
                    params: d.params.clone(),
                    fields: d.fields.clone(),
                    alias_of: d.alias_of.clone(),
                });
            }
            for f in &c.funcs {
                if let Some(owner) = &f.owner {
                    t.named.insert((fam, owner.clone()));
                    t.methods
                        .entry((fam, owner.clone(), f.name.clone()))
                        .or_default()
                        .push(MethodInfo { file: fi, ret: f.ret.clone(), is_async: f.is_async });
                }
                if let Some(ret) = &f.ret {
                    t.returns.entry(f.name.clone()).or_default().push(Returned {
                        file: fi,
                        owner: f.owner.clone(),
                        ret: ret.clone(),
                        is_async: f.is_async,
                    });
                }
            }
        }
        // a go type is one of each interface it has the methods of, which neither says
        for (ty, of) in satisfy::satisfied(caches) {
            t.supers.entry(("go", ty.clone())).or_default().insert(of.clone());
            t.subs.entry(("go", of)).or_default().insert(ty);
        }
        let traits: BTreeSet<(&'static str, String)> = t
            .defs
            .iter()
            .filter(|(_, ds)| ds.iter().any(|d| matches!(d.kind.as_str(), "trait" | "interface" | "protocol")))
            .map(|(k, _)| k.clone())
            .collect();
        // a trait's or an interface's methods, and those the project gives a type it does not define - a rust
        // impl of its trait for `Vec`, a C# extension method: any of them may be what a value of a library type,
        // read no closer than that, is given
        t.trait_methods = t
            .methods
            .keys()
            .filter(|(fam, owner, _)| traits.contains(&(*fam, owner.clone())) || !t.defined.contains(&(*fam, owner.clone())))
            .map(|(fam, _, name)| (*fam, name.clone()))
            .collect();
        t
    }

    fn is_project(&self, fam: &'static str, name: &str) -> bool {
        self.named.contains(&(fam, name.to_string()))
    }

    // Whether the project answers for `member` of a value of type `name`: a type it defines, or one it gives that
    // method. A library type the project only extends - `impl Summary for Vec<Fee>` - keeps the library's own
    // methods and fields.
    fn answers(&self, fam: &'static str, name: &str, member: Option<&str>) -> bool {
        if !self.is_project(fam, name) {
            return false;
        }
        self.defined.contains(&(fam, name.to_string()))
            || !library::knows(fam, name)
            || member.is_some_and(|m| self.methods.contains_key(&(fam, name.to_string(), m.to_string())))
    }

    fn defines(&self, fam: &'static str, owner: &str, method: &str) -> bool {
        self.methods.contains_key(&(fam, owner.to_string(), method.to_string()))
    }

    // the types whose `method` runs for a value of exactly `ty` - see `Reach::dispatch`
    fn runs(&self, fam: &'static str, ty: &str, method: &str) -> Vec<String> {
        if self.defines(fam, ty, method) {
            return vec![ty.to_string()];
        }
        self.related(fam, ty, true)
            .into_iter()
            .map(|level| level.into_iter().filter(|s| self.defines(fam, s, method)).collect::<Vec<_>>())
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    }

    // The types below `ty` whose `method` runs for a value of theirs, other than those in `runs`: each that defines
    // it again - and in go, where a type has its embedded fields' methods as its own, the field that gives it one.
    // Elsewhere a method a subtype inherits from beside `ty` is not what a call through `ty` names: through
    // `dyn Write`, `flush` is `Write`'s, whatever another trait of the type's calls its own.
    fn implementors(&self, fam: &'static str, ty: &str, method: &str, runs: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for sub in self.related(fam, ty, false).into_iter().flatten() {
            let found = match fam {
                "go" => self.runs(fam, &sub, method),
                _ if self.defines(fam, &sub, method) => vec![sub],
                _ => Vec::new(),
            };
            for r in found {
                if !runs.contains(&r) && !out.contains(&r) {
                    out.push(r);
                }
            }
        }
        out
    }

    // `ty` and every type it is declared to extend, nearest first, or every type declared to extend it
    fn related(&self, fam: &'static str, ty: &str, up: bool) -> Vec<Vec<String>> {
        let edges = if up { &self.supers } else { &self.subs };
        let mut seen = BTreeSet::from([ty.to_string()]);
        let mut levels = Vec::new();
        let mut level = vec![ty.to_string()];
        while !level.is_empty() && seen.len() < 256 {
            let next: Vec<String> = level
                .iter()
                .flat_map(|t| edges.get(&(fam, t.clone())).into_iter().flatten())
                .filter(|n| seen.insert((*n).clone()))
                .cloned()
                .collect();
            if !next.is_empty() {
                levels.push(next.clone());
            }
            level = next;
        }
        levels
    }

    // the type parameters a type is declared with, where its definitions agree on them
    fn params_of(&self, fam: &'static str, name: &str) -> Option<&[String]> {
        let defs = self.defs.get(&(fam, name.to_string()))?;
        let first = &defs.first()?.params;
        defs.iter().all(|d| d.params == *first).then_some(first.as_slice())
    }
}

// A type name that is a parameter nothing settled - `T`, `TKey` - or no name at all: the type is not known, which
// is not the same as one from outside the project
fn unsettled(name: &str) -> bool {
    let mut chars = name.chars();
    let generic = match (chars.next(), chars.next()) {
        (Some(c), None) => c.is_ascii_uppercase(),
        (Some('T'), Some(c)) => c.is_ascii_uppercase() && name.len() <= 8,
        _ => false,
    };
    name.is_empty() || name == "?" || generic
}

// languages whose functions always write what they return
fn declares_returns(lang: Language) -> bool {
    matches!(lang, Language::Rust | Language::Go | Language::C | Language::Cpp | Language::CSharp | Language::Zig)
}

// one answer, where every definition gives the same
fn agreed(mut tys: Vec<Ty>) -> Option<Ty> {
    let first = tys.pop()?;
    tys.iter().all(|t| *t == first).then_some(first)
}

// `Self` wherever it stands in `t`, replaced by the type it means
fn replace_self(t: Ty, own: &Ty) -> Ty {
    if t.name == "Self" && t.args.is_empty() {
        return own.clone();
    }
    Ty { name: t.name, args: t.args.into_iter().map(|a| replace_self(a, own)).collect() }
}

impl Reach {
    // What a call of `method` is made on, once the whole map is read: a type the project defines - reached through
    // a pointer where the pointer does not define the method itself - one from outside it, or an interface from
    // outside it whose method a type of the project's may be what runs. `None`: nothing the map holds settles it,
    // or a trait of the project's may have given an outside type the method.
    pub fn receiver(&self, file: usize, recv: &TyExpr, method: &str) -> Option<Receiver> {
        let fam = self.families[file];
        let mut t = self.eval(file, recv, 0)?;
        for _ in 0..8 {
            if self.typing.answers(fam, &t.name, Some(method)) {
                return Some(Receiver::Project(t.name));
            }
            if !self.typing.implementors(fam, &t.name, method, &[]).is_empty() {
                return Some(Receiver::Implemented(t.name));
            }
            if library::method(fam, &t, method).is_some() {
                return Some(Receiver::Outside);
            }
            match library::deref(fam, &t) {
                Some(inner) => t = inner,
                None => break,
            }
        }
        if unsettled(&t.name)
            || library::unsaid_pointee(fam, &t)
            || self.typing.trait_methods.contains(&(fam, method.to_string()))
        {
            return None;
        }
        Some(Receiver::Outside)
    }

    // Which definitions a call of `method` on a value of type `ty` runs. The type's own where it defines one, else
    // the nearest a trait, interface or base class it is declared with gives it - a trait's default, an inherited
    // method. And, since a value known only as `ty` may be of a type declared to extend it - or, in go, one that
    // has its methods - what runs for each of those: an implementation, an override.
    pub fn dispatch(&self, file: usize, ty: &str, method: &str) -> Dispatch {
        let fam = self.families[file];
        let runs = self.typing.runs(fam, ty, method);
        let overrides = self.typing.implementors(fam, ty, method, &runs);
        Dispatch { runs, overrides }
    }

    // The type a value has, as far as the map settles it - what `recv` names once every step is read
    pub fn value_type(&self, file: usize, recv: &TyExpr) -> Option<Ty> {
        self.eval(file, recv, 0)
    }

    // The type a value has, by the steps `recv` names
    pub(super) fn eval(&self, file: usize, e: &TyExpr, depth: usize) -> Option<Ty> {
        if depth > 32 {
            return None;
        }
        let fam = self.families[file];
        let t = match e {
            TyExpr::Is(t) => t.clone(),
            TyExpr::Returned(callee) => self.returned(file, callee)?,
            TyExpr::Field(b, name) => {
                let b = self.eval(file, b, depth + 1)?;
                self.field_of(fam, file, b, name, depth)?
            }
            TyExpr::Method(b, name) => {
                let b = self.eval(file, b, depth + 1)?;
                self.method_of(fam, b, name)?
            }
            TyExpr::Elem(b) => self.through(fam, self.eval(file, b, depth + 1)?, |t| library::elem(fam, t))?,
            TyExpr::Index(b) => self.through(fam, self.eval(file, b, depth + 1)?, |t| library::index(fam, t))?,
            TyExpr::Payload(b) => self.through(fam, self.eval(file, b, depth + 1)?, |t| library::payload(fam, t))?,
            TyExpr::Deref(b) => {
                let b = self.eval(file, b, depth + 1)?;
                library::deref(fam, &b).unwrap_or(b)
            }
        };
        Some(self.expand(fam, t, 0))
    }

    // an alias read as what it stands for, its parameters given what the use gives them
    fn expand(&self, fam: &'static str, t: Ty, depth: usize) -> Ty {
        if depth > 8 {
            return t;
        }
        let Some(defs) = self.typing.defs.get(&(fam, t.name.clone())) else { return t };
        // an alias only where every definition of the name is one: beside a struct of the same name it is
        // another module's type, and the name stays the project's own
        let targets: Option<Vec<Ty>> =
            defs.iter().map(|d| Some(d.alias_of.as_ref()?.substitute(&d.params, &t.args))).collect();
        match targets.and_then(agreed) {
            Some(a) if a.name == t.name => a,
            Some(a) => self.expand(fam, a, depth + 1),
            None => t,
        }
    }

    // `f` of `t`, or of what `t` points at. A value of the library's the model does not describe - a dependency's
    // type, a `~lib` - holds and hands out only values of the library's own, unless it carries one of the project's
    // types it could give back.
    fn through(&self, fam: &'static str, t: Ty, f: impl Fn(&Ty) -> Option<Ty>) -> Option<Ty> {
        let mut t = t;
        for _ in 0..8 {
            if let Some(found) = f(&t) {
                return Some(found);
            }
            match library::deref(fam, &t) {
                Some(inner) => t = inner,
                None if t.name == OPAQUE => return Some(t),
                None if library::knows(fam, &t.name) || self.typing.is_project(fam, &t.name) => return None,
                None => return self.outside_value(fam, &t),
            }
        }
        None
    }

    // What a member of a value of type `t` holds or hands back where neither the project nor the library model
    // says: a value of the library's own - unless a trait of the project's may have added the member, or the
    // value carries one of the project's types it could hand back
    fn outside_member(&self, fam: &'static str, t: &Ty, member: &str) -> Option<Ty> {
        if self.typing.trait_methods.contains(&(fam, member.to_string())) {
            return None;
        }
        self.outside_value(fam, t)
    }

    // what a value of the library's hands out where the model does not say: a value of the library's own, unless
    // it carries one of the project's types - or one not settled - that it could hand back
    fn outside_value(&self, fam: &'static str, t: &Ty) -> Option<Ty> {
        if t.mentions(&|n| self.typing.is_project(fam, n) || unsettled(n)) || library::unsaid_pointee(fam, t) {
            return None;
        }
        Some(Ty::named(OPAQUE))
    }

    // The type a field of `t` is declared with: the project's definition of `t` - its parameters given `t`'s
    // arguments - or the library's
    fn field_of(&self, fam: &'static str, file: usize, t: Ty, name: &str, depth: usize) -> Option<Ty> {
        let mut t = t;
        for _ in 0..8 {
            if self.typing.answers(fam, &t.name, None) {
                let defs = self.typing.defs.get(&(fam, t.name.clone()))?;
                let mut defs: Vec<&TypeInfo> = defs.iter().collect();
                // a type of that name the caller's crate is built against, where there is one
                narrow(&mut defs, |d| self.crates.may_reach(file, d.file, true));
                let tys: Vec<Ty> = defs
                    .iter()
                    .filter_map(|d| {
                        let f = d.fields.iter().find(|f| f.name == name)?;
                        let declared = self.eval(d.file, &f.ty, depth + 1)?;
                        Some(replace_self(declared.substitute(&d.params, &t.args), &t))
                    })
                    .collect();
                return agreed(tys);
            }
            if let Some(found) = library::field(fam, &t, name) {
                return Some(found);
            }
            match library::deref(fam, &t) {
                Some(inner) => t = inner,
                None => return self.outside_member(fam, &t, name),
            }
        }
        None
    }

    // What a method of `t` returns: the project's - `Self` its receiver, its owner's parameters given the
    // receiver's arguments - or the library's, through pointers that do not define it themselves
    fn method_of(&self, fam: &'static str, t: Ty, name: &str) -> Option<Ty> {
        let mut t = t;
        for _ in 0..8 {
            if self.typing.answers(fam, &t.name, Some(name)) {
                // its own method, else the one it inherits - whose owner's parameters the receiver's arguments
                // do not give
                let runs = self.typing.runs(fam, &t.name, name);
                let [owner] = &runs[..] else { return None };
                let recv = (*owner == t.name).then_some(&t);
                let defs = self.typing.methods.get(&(fam, owner.clone(), name.to_string()))?;
                let tys: Vec<Ty> = defs
                    .iter()
                    .filter_map(|m| match &m.ret {
                        Some(ret) => self.return_of(m.file, Some(owner), ret, recv, m.is_async),
                        // a method of a language that always writes its return type, and wrote none, returns
                        // nothing; elsewhere an unwritten one is merely unknown
                        None if m.is_async => None,
                        None => declares_returns(self.typing.langs[m.file]).then(|| Ty::named(OPAQUE)),
                    })
                    .collect();
                return agreed(tys);
            }
            match library::method(fam, &t, name) {
                Some(Lib::Returns(r)) => return Some(r),
                Some(Lib::Opaque) => return Some(Ty::named(OPAQUE)),
                Some(Lib::Unknown) => return None,
                None => {}
            }
            match library::deref(fam, &t) {
                Some(inner) => t = inner,
                None => return self.outside_member(fam, &t, name),
            }
        }
        None
    }

    // The type a definition's written return type names: go's `(value, error)` its value, `Self` the receiver or
    // the owner, the owner's type parameters what the receiver gives them - and, for an `async` definition, a
    // future of all that
    fn return_of(&self, file: usize, owner: Option<&str>, ret: &str, recv: Option<&Ty>, is_async: bool) -> Option<Ty> {
        let fam = self.families[file];
        // `auto`, `var`: the compiler's to work out, not written
        if matches!(ret.trim().trim_start_matches("->").trim(), "auto" | "var" | "dynamic" | "decltype(auto)") {
            return None;
        }
        let mut t = Ty::parse(ret, self.typing.langs[file])?;
        if fam == "go" && t.name == "()" {
            t = t.args.first()?.clone();
        }
        let own = recv.cloned().or_else(|| owner.map(Ty::named));
        if let Some(own) = &own {
            t = replace_self(t, own);
        }
        if let (Some(owner), Some(recv)) = (owner, recv) {
            if let Some(params) = self.typing.params_of(fam, owner) {
                t = t.substitute(params, &recv.args);
            }
        }
        if is_async {
            let future = if fam == "python" { "Awaitable" } else { "Future" };
            t = Ty::of(future, vec![t]);
        }
        Some(t)
    }

    // What calling `callee` - `make_fees`, `billing.Open`, `Fees::build` - returns: the definition beside the call,
    // the one the file imports, the one the qualifier's module or type holds. Where those still leave several that
    // disagree, nothing.
    fn returned(&self, file: usize, callee: &str) -> Option<Ty> {
        let (qualifier, name) = match callee.rfind(['.', ':']) {
            Some(i) => (Some(callee[..i].trim_end_matches(':')), &callee[i + 1..]),
            None => (None, callee),
        };
        let family = self.families[file];
        let mut defs: Vec<&Returned> =
            self.typing.returns.get(name).into_iter().flatten().filter(|r| self.families[r.file] == family).collect();
        // `fs::read_to_string()`: the library's, where nothing of the project's the path could name goes by it
        let nameable = |r: &&Returned| match qualifier.map(last_name) {
            Some(q) if q.starts_with(|c: char| c.is_ascii_uppercase()) => r.owner.as_deref() == Some(q),
            Some(q) => self.aliases[r.file].contains(q),
            None => true,
        };
        if !defs.iter().any(nameable) {
            return library::function(family, callee);
        }
        match qualifier.map(last_name) {
            // `Fees::build()` / `Fees.create()`: the type's own function
            Some(q) if q.starts_with(|c: char| c.is_ascii_uppercase()) => {
                defs.retain(|r| r.owner.as_deref() == Some(q));
            }
            // `billing.Open()` / `fees::make()`: the module or package the qualifier names, and nothing when it
            // names none - `client.make()` is a call on a local whose type is not known
            Some(q) => {
                if !narrow(&mut defs, |r| self.aliases[r.file].contains(q)) {
                    return None;
                }
            }
            // `make_fees()`: the one beside the call, else the one this file imports, else the only one - where
            // the language reaches another file's function without naming it in an import, or a glob brings it in
            None => {
                let imported = self.imported[file].get(name);
                let named = narrow(&mut defs, |r| r.file == file)
                    || narrow(&mut defs, |r| imported.is_some_and(|s| s.contains(&r.file)));
                let lang = self.typing.langs[file];
                let imports_by_name =
                    matches!(lang, Language::Rust | Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Python);
                if !named && (defs.len() > 1 || (imports_by_name && !self.typing.globbed[file])) {
                    return None;
                }
            }
        }
        let tys: Vec<Ty> = defs.iter().filter_map(|r| self.return_of(r.file, r.owner.as_deref(), &r.ret, None, r.is_async)).collect();
        agreed(tys)
    }
}
