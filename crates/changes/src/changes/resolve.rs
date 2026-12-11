use super::manifests::{manifest_identities, manifest_identity};
use super::services::assign;
use crate::coverage::{PathTo, Reach, Receiver};
use crate::languages::Language;
use crate::model::{CallSite, FileCache, Import};
use crate::paths::{module_segments, names_project, path_str};
use crate::par;
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// A language family (`Language::family`): a call reaches a definition in its own family and no other - an rpc,
// which has edges of its own, aside. A `Ledger` in rust and one in typescript are two types.
pub(super) type Family = &'static str;
// a name as one family knows it
pub(super) type Named = (Family, String);

pub(super) struct OwnedCall {
    pub(super) service: String,
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) name: String,
    pub(super) qualifier: Option<String>,
    // declared type of the receiver, when the extractor could resolve one
    pub(super) recv_type: Option<String>,
    // the language declares types the syntax tree can read, so this call is
    // resolved by evidence only - never by a bare name match
    pub(super) typed: bool,
    pub(super) family: Family,
    // what a typed call is written through, read as coverage reads it
    pub(super) through: Through,
    // The services holding a definition of the name this call could be built against and name - see
    // `coverage::Reach::may_name`. `None` where nothing is ruled out, which leaves the call to its evidence.
    pub(super) nameable: Option<BTreeSet<String>>,
}

// What a call in a typed language is written through - its qualifier, read from the root in the caller's scope
// (`coverage::Reach::path_to`). Untyped calls are `Loose`: the older, wordier evidence still decides those.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Through {
    Loose,
    // a bare name, or a path that only points back at the caller (`crate::f()`, `super::f()`, `self.f()`)
    Here,
    // a method of a value (`x.f()`, `make().f()`): its type alone says what it reaches
    Value,
    // a path starting outside the project, or a bare name imported from outside it
    Outside,
    // a path ending at a module (`billing::charge`, `money.Charge`): a free function there
    Module(String),
    // a path ending at a type (`Ledger::open`): that type's own function
    Type(String),
    // a method of a value of an interface or trait that declares no definition of it to run - a go interface,
    // go's `error`: whichever of these types' the value is runs, and nothing says which
    Dispatch(Vec<String>),
}

// a project-defined type named in a signature: a dependency the call map
// cannot see, because using a type is not calling a function
pub(super) struct TypeRef {
    pub(super) service: String,
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) type_name: String,
    pub(super) family: Family,
    // the services defining the type that the referring crate is built against, where any is ruled out
    pub(super) nameable: Option<BTreeSet<String>>,
}

pub(super) struct Indexes {
    // (family, name) -> services defining a function of that name
    pub(super) def_services: BTreeMap<Named, BTreeSet<String>>,
    // (family, name) -> services defining a free function of that name: what a bare name or a path ending at
    // a module may reach in a typed language, where a method takes a receiver
    pub(super) free_services: BTreeMap<Named, BTreeSet<String>>,
    // (family, owning type, method) -> services. The precise address of a method, so a
    // call through a typed receiver resolves without guessing.
    pub(super) method_services: BTreeMap<(Family, String, String), BTreeSet<String>>,
    // (family, method) -> services defining a method of that name on any type: what a call on a value whose
    // type is not known may have meant, reported as such and never made an edge
    pub(super) method_defs: BTreeMap<Named, BTreeSet<String>>,
    // (family, type name) -> services defining it
    pub(super) type_services: BTreeMap<Named, BTreeSet<String>>,
    // module identity a qualifier can name: a go `package`, a c++ `namespace`,
    // a rust `mod`, a file stem, a facade directory
    pub(super) module_services: BTreeMap<Named, BTreeSet<String>>,
    // project identity from a manifest (crate name, go module path, npm name)
    pub(super) project_services: BTreeMap<String, BTreeSet<String>>,
    // file -> imported name -> services that name was imported from
    pub(super) imports: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    // file -> imported name -> where that import lands, when its path says so
    // exactly (a go module path, a relative path). It outranks `imports`, whose
    // per-segment matching cannot tell two services' `store` packages apart.
    pub(super) exact_imports: BTreeMap<String, BTreeMap<String, Landing>>,
    pub(super) wildcard_imports: BTreeMap<String, BTreeSet<String>>,
    // file -> the names its imports bind from outside the project (`Node` from `tree_sitter`)
    pub(super) external: BTreeMap<String, BTreeSet<String>>,
    pub(super) calls: Vec<OwnedCall>,
    pub(super) type_refs: Vec<TypeRef>,
}

// Where an import lands, read from its path rather than guessed from its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Landing {
    // the services owning the files the import names - none when no service does
    Project(BTreeSet<String>),
    // a package from outside the project: the standard library or a dependency
    External,
}

pub(super) fn build_indexes(
    root: &Path,
    caches: &[FileCache],
    matchers: &[(String, GlobSet)],
    reach: &Reach,
) -> Indexes {
    let mut idx = Indexes {
        def_services: BTreeMap::new(),
        free_services: BTreeMap::new(),
        method_services: BTreeMap::new(),
        method_defs: BTreeMap::new(),
        type_services: BTreeMap::new(),
        module_services: BTreeMap::new(),
        project_services: project_identities(root, matchers),
        imports: BTreeMap::new(),
        exact_imports: BTreeMap::new(),
        calls: Vec::new(),
        type_refs: Vec::new(),
        wildcard_imports: BTreeMap::new(),
        external: BTreeMap::new(),
    };

    // pass 1: definitions, types and module identities
    let mut places = Places::default();
    // each file's services, and every definition and type by name, for what a call may land on at all
    let mut file_services: Vec<Vec<String>> = Vec::with_capacity(caches.len());
    let mut defs_named: BTreeMap<(Family, &str), Vec<(usize, usize)>> = BTreeMap::new();
    let mut types_named: BTreeMap<(Family, &str), Vec<usize>> = BTreeMap::new();
    for (fi, cache) in caches.iter().enumerate() {
        for (ki, f) in cache.funcs.iter().enumerate() {
            defs_named.entry((cache.language.family(), f.name.as_str())).or_default().push((fi, ki));
        }
        for t in &cache.types {
            types_named.entry((cache.language.family(), t.name.as_str())).or_default().push(fi);
        }
        file_services.push(assign(matchers, &path_str(&cache.rel_path)));
    }
    for cache in caches {
        let rel = path_str(&cache.rel_path);
        let services = assign(matchers, &rel);
        places.add(&rel, &services);
        let fam = cache.language.family();
        let named = |n: &str| (fam, n.to_string());
        for s in &services {
            for f in &cache.funcs {
                idx.def_services.entry(named(&f.name)).or_default().insert(s.clone());
                match &f.owner {
                    Some(owner) => {
                        idx.method_services
                            .entry((fam, owner.clone(), f.name.clone()))
                            .or_default()
                            .insert(s.clone());
                        idx.method_defs.entry(named(&f.name)).or_default().insert(s.clone());
                    }
                    None => {
                        idx.free_services.entry(named(&f.name)).or_default().insert(s.clone());
                    }
                }
            }
            for t in &cache.types {
                idx.type_services.entry(named(&t.name)).or_default().insert(s.clone());
                // a type name is also a qualifier (`Client::new`)
                idx.module_services.entry(named(&t.name)).or_default().insert(s.clone());
            }
            for m in &cache.modules {
                idx.module_services.entry(named(m)).or_default().insert(s.clone());
            }
            // the file stem, and the directory a facade file stands for
            if let Some(stem) = cache.rel_path.file_stem().and_then(|x| x.to_str()) {
                idx.module_services.entry(named(stem)).or_default().insert(s.clone());
                if matches!(stem, "__init__" | "index" | "mod" | "lib") {
                    if let Some(dir) = cache
                        .rel_path
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|d| d.to_str())
                    {
                        idx.module_services.entry(named(dir)).or_default().insert(s.clone());
                    }
                }
            }
        }
    }

    let go = go_modules(root, caches);

    // pass 2: imports, calls, type references - read only what pass 1 built, so worked out at once per file
    let per_file = par::map(caches.len(), |i| {
        let cache = &caches[i];
        let rel = path_str(&cache.rel_path);
        let services = assign(matchers, &rel);
        let typed = cache.language.is_typed();
        let fam = cache.language.family();
        let named = |n: &str| (fam, n.to_string());

        // where each name an import binds lands, when the import's path says so exactly
        let mut exact: BTreeMap<String, Landing> = BTreeMap::new();
        for imp in &cache.imports {
            for name in bound_names(&cache.language, imp) {
                if let Some(at) = land(&cache.language, &imp.module, &name, &rel, &go, &places) {
                    exact.insert(name, at);
                }
            }
        }

        // which services each imported name could have come from
        let mut wildcard: BTreeSet<String> = BTreeSet::new();
        let mut bound: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for imp in &cache.imports {
            // an import from a project's crate or package is from that project, whatever its modules are called -
            // and from no service at all when none owns the project
            let mut from: BTreeSet<String> = BTreeSet::new();
            let mut named_project = false;
            for (id, svcs) in &idx.project_services {
                if names_project(&imp.module, id) {
                    named_project = true;
                    from.extend(svcs.iter().cloned());
                }
            }
            if !named_project {
                for seg in module_segments(&imp.module) {
                    if let Some(svcs) = idx.module_services.get(&named(seg)) {
                        from.extend(svcs.iter().cloned());
                    }
                }
                // `use crate::{scan, render}` binds names that are themselves modules
                for n in &imp.names {
                    if let Some(svcs) = idx.module_services.get(&named(n)) {
                        from.extend(svcs.iter().cloned());
                    }
                }
            }
            if from.is_empty() {
                continue;
            }
            if imp.names.is_empty() {
                wildcard.extend(from.iter().cloned());
            }
            for n in &imp.names {
                bound.entry(n.clone()).or_default().extend(from.iter().cloned());
            }
        }

        // the services among `files` that pass `open`, when it rules any out
        let narrowed = |files: &mut dyn Iterator<Item = (usize, bool)>| -> Option<BTreeSet<String>> {
            let mut out = BTreeSet::new();
            let mut ruled_out = false;
            for (f, open) in files {
                if open {
                    out.extend(file_services[f].iter().cloned());
                } else {
                    ruled_out = true;
                }
            }
            ruled_out.then_some(out)
        };
        let mut calls = Vec::new();
        for c in &cache.calls {
            // the receiver's type, read through every definition the map holds, as coverage reads it
            let recv = c.recv_type.as_ref().and_then(|r| reach.receiver(i, r, &c.name));
            let mut through = through_of(c, cache, i, reach);
            let recv_type = match recv {
                // the type whose method runs: the receiver's own, else the one it inherits it from - or, where it
                // has none to run, each implementation the value may be
                Some(Receiver::Project(ty)) => {
                    let dispatch = reach.dispatch(i, &ty, &c.name);
                    match &dispatch.runs[..] {
                        [owner] => Some(owner.clone()),
                        [] if typed && !dispatch.overrides.is_empty() => {
                            through = Through::Dispatch(dispatch.overrides);
                            None
                        }
                        _ => Some(ty),
                    }
                }
                Some(Receiver::Implemented(ty)) if typed => {
                    through = Through::Dispatch(reach.dispatch(i, &ty, &c.name).overrides);
                    None
                }
                // a value from outside the project: in a typed language the call leaves it
                Some(Receiver::Outside) if typed => {
                    through = Through::Outside;
                    None
                }
                _ => None,
            };
            // where a definition of the name could be landed on from here at all - typed languages say
            let nameable = defs_named.get(&(fam, c.name.as_str())).filter(|_| typed).and_then(|defs| {
                narrowed(&mut defs.iter().map(|&(f, k)| (f, reach.may_name(caches, i, (f, k), c.test_ctx))))
            });
            for s in &services {
                calls.push(OwnedCall {
                    service: s.clone(),
                    file: rel.clone(),
                    line: c.line,
                    name: c.name.clone(),
                    qualifier: c.qualifier.clone(),
                    recv_type: recv_type.clone(),
                    typed,
                    family: fam,
                    through: through.clone(),
                    nameable: nameable.clone(),
                });
            }
        }

        // a signature that mentions another service's type depends on it even
        // if it never calls into it
        let mut type_refs = Vec::new();
        if typed {
            for f in &cache.funcs {
                let mentioned = f
                    .param_types
                    .iter()
                    .cloned()
                    .chain(f.ret.iter().map(|r| crate::extract::normalize_type(r)))
                    .chain(f.owner.iter().cloned());
                for t in mentioned.filter(|t| !t.is_empty()) {
                    // a type is named only from a crate built against the one defining it
                    let nameable = types_named.get(&(fam, t.as_str())).and_then(|files| {
                        narrowed(&mut files.iter().map(|&b| (b, reach.crates.may_reach(i, b, f.test_ctx))))
                    });
                    for s in &services {
                        type_refs.push(TypeRef {
                            service: s.clone(),
                            file: rel.clone(),
                            line: f.line,
                            type_name: t.clone(),
                            family: fam,
                            nameable: nameable.clone(),
                        });
                    }
                }
            }
        }
        (rel, bound, exact, wildcard, calls, type_refs, reach.external[i].clone())
    });
    for (rel, bound, exact, wildcard, calls, type_refs, external) in per_file {
        if !external.is_empty() {
            idx.external.insert(rel.clone(), external);
        }
        if !wildcard.is_empty() {
            idx.wildcard_imports.entry(rel.clone()).or_default().extend(wildcard);
        }
        if !exact.is_empty() {
            idx.exact_imports.insert(rel.clone(), exact);
        }
        idx.imports.entry(rel).or_default().extend(bound);
        idx.calls.extend(calls);
        idx.type_refs.extend(type_refs);
    }
    idx
}

// Project identities declared by manifests, mapped to the services that own them. This makes a
// cross-*project* import resolvable: the name it imports is a package name, not a path in this repo. A project
// no service owns is kept, with none: a path into it names that project and nothing a service holds, however
// its modules are called.
fn project_identities(
    root: &Path,
    matchers: &[(String, GlobSet)],
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, rel_dir) in manifest_identities(root) {
        // the manifest's directory decides which services own the project
        let probe = if rel_dir.is_empty() {
            "src/lib".to_string()
        } else {
            format!("{rel_dir}/src/lib")
        };
        let services = assign(matchers, &probe);
        let services = if services.is_empty() {
            assign(matchers, &format!("{rel_dir}/x"))
        } else {
            services
        };
        out.entry(id).or_default().extend(services);
    }
    out
}

// Where each file sits, so an import that names a path is looked up rather than
// guessed: by directory (a go package is its directory, a python or js package
// its `__init__`/`index`) and by path without the extension (`./store` is
// `store.ts`, `.store` is `store.py`). A file no service owns is still placed,
// with no services, so an import that lands there is not mistaken for one
// that lands nowhere.
#[derive(Default)]
struct Places {
    dirs: BTreeMap<String, BTreeSet<String>>,
    stems: BTreeMap<String, BTreeSet<String>>,
}

impl Places {
    fn add(&mut self, rel: &str, services: &[String]) {
        self.dirs.entry(parent_dir(rel).to_string()).or_default().extend(services.iter().cloned());
        self.stems.entry(strip_ext(rel).to_string()).or_default().extend(services.iter().cloned());
    }

    // the files a relative import names: a module file, or a package directory
    fn at(&self, path: &str) -> Option<&BTreeSet<String>> {
        self.stems
            .get(path)
            .or_else(|| self.stems.get(strip_ext(path)))
            .or_else(|| self.dirs.get(path))
    }
}

// The go modules the scanned code lives in.
#[derive(Default)]
struct GoModules {
    // (module path, directory its go.mod sits in)
    modules: Vec<(String, String)>,
    // directory holding go source -> the directory of the go.mod governing it
    governs: BTreeMap<String, Option<String>>,
}

// Find the go.mod governing every directory that holds go source, by walking up from each one.
// The bounded walk from the root can miss a deep module, and an import under it would read as external.
fn go_modules(root: &Path, caches: &[FileCache]) -> GoModules {
    let mut go = GoModules::default();
    for cache in caches.iter().filter(|c| matches!(c.language, Language::Go)) {
        let rel = path_str(&cache.rel_path);
        let mut walked = Vec::new();
        let mut at = Some(parent_dir(&rel).to_string());
        let governing = loop {
            let Some(dir) = at else { break None };
            if let Some(known) = go.governs.get(&dir) {
                break known.clone();
            }
            walked.push(dir.clone());
            let declared = fs::read_to_string(root.join(&dir).join("go.mod"))
                .ok()
                .and_then(|text| manifest_identity("go.mod", &text));
            if let Some(module) = declared {
                go.modules.push((module, dir.clone()));
                break Some(dir);
            }
            at = (!dir.is_empty()).then(|| parent_dir(&dir).to_string());
        };
        for dir in walked {
            go.governs.insert(dir, governing.clone());
        }
    }
    go
}

// The names an import binds. A go import binds its package name, which for a major-version path
// (`.../chi/v5`, `gopkg.in/yaml.v3`) is the segment before the version, not the last segment.
fn bound_names(lang: &Language, imp: &Import) -> Vec<String> {
    let mut names = imp.names.clone();
    if matches!(lang, Language::Go) {
        let segs: Vec<&str> = module_segments(&imp.module).collect();
        if let [.., pkg, last] = segs[..] {
            let versioned = last.len() > 1
                && last.starts_with('v')
                && last[1..].bytes().all(|b| b.is_ascii_digit());
            if versioned && names.iter().any(|n| n == last) {
                names.push(pkg.to_string());
            }
        }
    }
    names
}

// Where one import lands, when its path says so exactly: a go package directory or an external, or a
// path beside the importing file for a relative import. `None` is left to the loose matching.
fn land(
    lang: &Language,
    module: &str,
    name: &str,
    rel: &str,
    go: &GoModules,
    places: &Places,
) -> Option<Landing> {
    let dir = parent_dir(rel);
    match lang {
        Language::Go => {
            // only code inside a module imports by module path
            go.governs.get(dir)?.as_ref()?;
            let under = |id: &str| {
                module == id || module.strip_prefix(id).is_some_and(|r| r.starts_with('/'))
            };
            let Some((id, at)) = go
                .modules
                .iter()
                .filter(|(id, _)| under(id))
                .max_by_key(|(id, _)| id.len())
            else {
                return Some(Landing::External);
            };
            let target = normalize(&format!("{at}/{}", &module[id.len()..]))?;
            places.dirs.get(&target).map(|s| Landing::Project(s.clone()))
        }
        Language::JavaScript | Language::TypeScript | Language::Tsx => {
            if !(module.starts_with("./") || module.starts_with("../")) {
                return None;
            }
            let target = normalize(&format!("{dir}/{module}"))?;
            places.at(&target).map(|s| Landing::Project(s.clone()))
        }
        Language::Python => {
            let rest = module.trim_start_matches('.');
            let dots = module.len() - rest.len();
            if dots == 0 {
                return None;
            }
            // one dot is the file's own package, each further dot one package up
            let mut base = dir.to_string();
            for _ in 1..dots {
                base = normalize(&format!("{base}/.."))?;
            }
            if rest.is_empty() {
                // `from . import store`: a module beside the file, or a name the package defines
                let target = normalize(&format!("{base}/{name}"))?;
                return places
                    .at(&target)
                    .or_else(|| places.dirs.get(&base))
                    .map(|s| Landing::Project(s.clone()));
            }
            let target = normalize(&format!("{base}/{}", rest.replace('.', "/")))?;
            places.at(&target).map(|s| Landing::Project(s.clone()))
        }
        _ => None,
    }
}

// `a/b/../c/./d` -> `a/c/d`; `None` when the path climbs out of the project
fn normalize(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            seg => out.push(seg),
        }
    }
    Some(out.join("/"))
}

// `a/b/store.ts` -> `a/b`; a file at the root is in ``
fn parent_dir(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

// `a/b/store.ts` -> `a/b/store`; a name with no extension is its own stem
fn strip_ext(path: &str) -> &str {
    let name_at = path.rfind('/').map_or(0, |i| i + 1);
    match path[name_at..].rfind('.') {
        Some(dot) if dot > 0 => &path[..name_at + dot],
        _ => path,
    }
}

// How a cross-service edge was established. Ordered strongest first: a typed
// receiver is the only one that identifies a target without any inference.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Via {
    ReceiverType,
    Qualifier,
    Import,
    Project,
    TypeReference,
    NameOnly,
}

impl Via {
    pub(super) fn label(self) -> &'static str {
        match self {
            Via::ReceiverType => "receiver-type",
            Via::Qualifier => "qualifier",
            Via::Import => "import",
            Via::Project => "project",
            Via::TypeReference => "type-reference",
            Via::NameOnly => "name-only",
        }
    }
}

// How a call in a typed language is written, read the way coverage and the call graph read it - so the three
// cannot disagree about what one call reaches. Untyped calls are left to the loose evidence.
fn through_of(c: &CallSite, cache: &FileCache, file: usize, reach: &Reach) -> Through {
    if !cache.language.is_typed() {
        return Through::Loose;
    }
    // `self.f()` names the caller's own type, which `recv_type` holds when the extractor knows it
    let own_instance = c.qualifier.as_deref().is_some_and(|q| matches!(q.trim(), "self" | "Self" | "this" | "cls"));
    if c.on_value && !own_instance {
        return Through::Value;
    }
    match c.qualifier.as_deref() {
        None if reach.external[file].contains(&c.name) => Through::Outside,
        None => Through::Here,
        Some(q) => match reach.path_to(file, cache.language, &cache.modules, q) {
            PathTo::Here => Through::Here,
            PathTo::Outside => Through::Outside,
            PathTo::Within { owner: Some(ty), .. } => Through::Type(ty.to_string()),
            PathTo::Within { module, .. } => Through::Module(module.unwrap_or_default().to_string()),
        },
    }
}

// One service among the ones that answer, or why there is none
fn one_of(answer: BTreeSet<String>, via: Via) -> Result<(String, Via), (String, Vec<String>)> {
    let mut all: Vec<String> = answer.into_iter().collect();
    match all.len() {
        1 => Ok((all.remove(0), via)),
        0 => Err(("no-evidence".into(), all)),
        _ => Err(("ambiguous".into(), all)),
    }
}

// Where the caller's file brings `name` in from: by the import's path where that says exactly, else by the
// services its words name. `None`: no import binds it.
fn binding(idx: &Indexes, file: &str, name: &str) -> Option<Landing> {
    if let Some(at) = idx.exact_imports.get(file).and_then(|m| m.get(name)) {
        return Some(at.clone());
    }
    idx.imports.get(file).and_then(|m| m.get(name)).map(|from| Landing::Project(from.clone()))
}

// A call in a typed language reaches what its receiver's type names, or what the path it is written through
// names - read from the path's root - and nothing a name alone would match. A name the caller's own service
// answers to is its own: the call stays home. What cannot be tied is reported, never made an edge.
fn resolve_typed(call: &OwnedCall, idx: &Indexes) -> Result<(String, Via), (String, Vec<String>)> {
    let named = |n: &str| (call.family, n.to_string());
    let others = |set: &BTreeSet<String>| -> Vec<String> {
        set.iter().filter(|s| **s != call.service).cloned().collect()
    };
    let local = || -> Result<(String, Via), (String, Vec<String>)> { Err(("local".to_string(), Vec::new())) };

    // the type the call goes through: the receiver's, or the one a path ends at (`Ledger::open`)
    let ty = match (&call.recv_type, &call.through) {
        (Some(ty), _) | (None, Through::Type(ty)) => Some(ty),
        _ => None,
    };
    if let Some(ty) = ty {
        let Some(svcs) = idx.method_services.get(&(call.family, ty.clone(), call.name.clone())) else {
            // a type from outside the project, or one whose method of this name the project does not define
            return Err(("external".into(), Vec::new()));
        };
        // which of the services defining the type the caller's file brings it in from, where it says
        let mut answer = svcs.clone();
        if let Some(Landing::Project(from)) = binding(idx, &call.file, ty) {
            let bound: BTreeSet<String> = answer.intersection(&from).cloned().collect();
            if !bound.is_empty() {
                answer = bound;
            }
        }
        if answer.contains(&call.service) {
            return local();
        }
        let via = if call.recv_type.is_some() { Via::ReceiverType } else { Via::Qualifier };
        return one_of(answer, via);
    }

    match &call.through {
        // A method of a value whose type is not known: only that type could say which method runs. Reported
        // with the services that define a method of the name - what it may have been - and never an edge.
        Through::Value => {
            let may: Vec<String> = idx.method_defs.get(&named(&call.name)).map(&others).unwrap_or_default();
            Err((if may.is_empty() { "external" } else { "no-evidence" }.into(), may))
        }
        Through::Outside => Err(("external".into(), Vec::new())),
        // A call through an interface: each implementation is one the call may run - reported with the services
        // holding them, never an edge. Where the caller's own service holds them all, the call stays home.
        Through::Dispatch(owners) => {
            let held: BTreeSet<String> = owners
                .iter()
                .flat_map(|o| idx.method_services.get(&(call.family, o.clone(), call.name.clone())).into_iter().flatten())
                .cloned()
                .collect();
            if held.is_empty() {
                return Err(("external".into(), Vec::new()));
            }
            if held.iter().all(|s| *s == call.service) {
                return local();
            }
            Err(("dispatch".into(), others(&held)))
        }
        // `billing::charge()`, `money.Charge()`: a free function in the module the path ends at - the one its
        // root's import names, else the module, service or project of that name
        Through::Module(module) => {
            let Some(free) = idx.free_services.get(&named(&call.name)) else {
                return Err(("undefined".into(), Vec::new()));
            };
            let segs: Vec<&str> = call.qualifier.as_deref().map(|q| module_segments(q).collect()).unwrap_or_default();
            let relative = |s: &str| matches!(s, "crate" | "self" | "super" | "Self" | "this");
            // `crate::x::f()` is the caller's own crate, whatever `x` is called elsewhere
            let anchored = segs.first().is_some_and(|s| relative(s));
            let root = segs.iter().copied().find(|s| !relative(s));
            match root.and_then(|r| binding(idx, &call.file, r)) {
                Some(Landing::External) => return Err(("external".into(), Vec::new())),
                Some(Landing::Project(from)) if from.contains(&call.service) => return local(),
                Some(Landing::Project(from)) => {
                    let answer: BTreeSet<String> = free.intersection(&from).cloned().collect();
                    if !answer.is_empty() {
                        return one_of(answer, Via::Qualifier);
                    }
                }
                None => {}
            }
            // A path starting at a project's crate or package names it outright (`ccc_core::paths::f()`). One no
            // service owns is reached by nothing a service holds, however its modules are called.
            let owners: Vec<&BTreeSet<String>> = root
                .filter(|_| !anchored)
                .iter()
                .flat_map(|r| idx.project_services.iter().filter(move |(id, _)| names_project(r, id)))
                .map(|(_, svcs)| svcs)
                .collect();
            if !owners.is_empty() {
                let projects: BTreeSet<String> = owners.into_iter().flatten().cloned().collect();
                if projects.is_empty() {
                    return Err(("unowned".into(), Vec::new()));
                }
                if projects.contains(&call.service) {
                    return local();
                }
                let answer: BTreeSet<String> = free.intersection(&projects).cloned().collect();
                if answer.is_empty() {
                    return Err(("no-evidence".into(), others(free)));
                }
                return one_of(answer, Via::Project);
            }
            // A module the caller's own service has is the one an unimported path means (`resolve::f()` beside
            // a `mod resolve`), whoever else has a module of the name; else the module or service of that name.
            let mut place: BTreeSet<String> = idx.module_services.get(&named(module)).cloned().unwrap_or_default();
            if place.contains(&call.service) {
                return local();
            }
            place.extend(free.iter().filter(|s| qualifier_names_service(module, s)).cloned());
            let answer: BTreeSet<String> = free.intersection(&place).cloned().collect();
            if answer.contains(&call.service) {
                return local();
            }
            if answer.is_empty() {
                return Err(("no-evidence".into(), others(free)));
            }
            one_of(answer, Via::Qualifier)
        }
        // A bare name, or `crate::f()`: what an import binds it to, else the whole of a module a glob brought
        // in - and where the caller's own service defines a free function of the name, that one.
        _ => {
            let Some(free) = idx.free_services.get(&named(&call.name)) else {
                return Err(("undefined".into(), Vec::new()));
            };
            match binding(idx, &call.file, &call.name) {
                Some(Landing::External) => return Err(("external".into(), Vec::new())),
                Some(Landing::Project(from)) if from.contains(&call.service) => return local(),
                Some(Landing::Project(from)) => {
                    let answer: BTreeSet<String> = free.intersection(&from).cloned().collect();
                    if !answer.is_empty() {
                        return one_of(answer, Via::Import);
                    }
                }
                None => {}
            }
            if free.contains(&call.service) {
                return local();
            }
            if let Some(from) = idx.wildcard_imports.get(&call.file) {
                let answer: BTreeSet<String> = free.intersection(from).cloned().collect();
                if !answer.is_empty() {
                    return one_of(answer, Via::Import);
                }
            }
            let elsewhere = others(free);
            Err((if elsewhere.len() > 1 { "ambiguous" } else { "no-evidence" }.into(), elsewhere))
        }
    }
}

// Attribute one call to a target service, with the evidence that did it - and never to a service the call could
// not be built against or could not name a definition in (`OwnedCall::nameable`): that is reported
// `unreachable`, not drawn, whatever the evidence.
pub(super) fn resolve_call(call: &OwnedCall, idx: &Indexes) -> Result<(String, Via), (String, Vec<String>)> {
    let found = if call.typed { resolve_typed(call, idx) } else { resolve_loose(call, idx) };
    match (found, &call.nameable) {
        (Ok((target, _)), Some(open)) if !open.contains(&target) => Err(("unreachable".into(), vec![target])),
        (found, _) => found,
    }
}

// The evidence for an untyped call. A bare name defined in one other service counts only here, flagged
// `name-only`; typed languages go by type and path alone - see `resolve_typed`.
fn resolve_loose(call: &OwnedCall, idx: &Indexes) -> Result<(String, Via), (String, Vec<String>)> {
    let named = |n: &str| (call.family, n.to_string());
    let definers = idx.def_services.get(&named(&call.name));
    let others = |set: &BTreeSet<String>| -> Vec<String> {
        set.iter().filter(|s| **s != call.service).cloned().collect()
    };

    // the receiver's declared type addresses the method exactly
    if let Some(ty) = &call.recv_type {
        if let Some(svcs) = idx.method_services.get(&(call.family, ty.clone(), call.name.clone())) {
            let cands = others(svcs);
            match cands.len() {
                1 => return Ok((cands[0].clone(), Via::ReceiverType)),
                0 => {}
                _ => return Err(("ambiguous".into(), cands)),
            }
        }
    }

    let Some(definers) = definers else {
        return Err(("undefined".into(), Vec::new()));
    };
    let defined_elsewhere: BTreeSet<String> = others(definers).into_iter().collect();
    if defined_elsewhere.is_empty() {
        return Err(("local".into(), Vec::new()));
    }

    // The import in the caller's own file that binds the qualifier (or the
    // bare callee) says which package it means. Two services can each have a
    // `store` with a `Get`; the qualifier's words fit both, but the import path
    // names one of them - the caller's own, another service's, or none in the
    // project at all. Weighed before the words, so a call into the caller's own
    // package is never handed to a same-named package elsewhere.
    let binder = match call.qualifier.as_deref() {
        Some(q) => module_segments(q).next(),
        None => Some(call.name.as_str()),
    };
    let landing = binder.and_then(|b| idx.exact_imports.get(&call.file)?.get(b));
    match landing {
        Some(Landing::External) => return Err(("external".into(), Vec::new())),
        Some(Landing::Project(svcs)) if svcs.contains(&call.service) => {
            return Err(("local".into(), Vec::new()))
        }
        Some(Landing::Project(svcs)) => {
            let cands: Vec<String> = defined_elsewhere.intersection(svcs).cloned().collect();
            let via = if call.qualifier.is_some() { Via::Qualifier } else { Via::Import };
            match cands.len() {
                1 => return Ok((cands[0].clone(), via)),
                // lands in code no service owns, or one that defines no such name: the loose evidence below decides
                0 => {}
                _ => return Err(("ambiguous".into(), cands)),
            }
        }
        None => {}
    }

    // a qualifier naming the target's module, type, service or project
    if let Some(q) = call.qualifier.as_deref() {
        let mut named: BTreeSet<String> = BTreeSet::new();
        for seg in module_segments(q) {
            if let Some(svcs) = idx.module_services.get(&(call.family, seg.to_string())) {
                named.extend(svcs.iter().cloned());
            }
            for s in &defined_elsewhere {
                if qualifier_names_service(seg, s) {
                    named.insert(s.clone());
                }
            }
        }
        let mut via = Via::Qualifier;
        for (id, svcs) in &idx.project_services {
            if names_project(q, id) && !svcs.is_empty() {
                named.extend(svcs.iter().cloned());
                via = Via::Project;
            }
        }
        let cands: Vec<String> = defined_elsewhere.intersection(&named).cloned().collect();
        match cands.len() {
            1 => return Ok((cands[0].clone(), via)),
            0 => {}
            _ => return Err(("ambiguous".into(), cands)),
        }
    }

    // the callee was imported from the target
    if let Some(from) = idx.imports.get(&call.file).and_then(|m| m.get(&call.name)) {
        let cands: Vec<String> = defined_elsewhere.intersection(from).cloned().collect();
        match cands.len() {
            1 => return Ok((cands[0].clone(), Via::Import)),
            0 => {}
            _ => return Err(("ambiguous".into(), cands)),
        }
    }

    // the whole of a target was made available, and it defines the callee
    if let Some(from) = idx.wildcard_imports.get(&call.file) {
        let cands: Vec<String> = defined_elsewhere.intersection(from).cloned().collect();
        match cands.len() {
            1 => return Ok((cands[0].clone(), Via::Import)),
            0 => {}
            _ => return Err(("ambiguous".into(), cands)),
        }
    }

    // untyped languages only: a single definer, on the name alone - and not where the caller's own service
    // defines the name too, which is the likelier one and no less evidenced
    if !call.typed && defined_elsewhere.len() == 1 && !definers.contains(&call.service) {
        return Ok((
            defined_elsewhere.iter().next().unwrap().clone(),
            Via::NameOnly,
        ));
    }
    Err((
        if defined_elsewhere.len() > 1 { "ambiguous" } else { "no-evidence" }.into(),
        defined_elsewhere.into_iter().collect(),
    ))
}

// The service whose type a signature names, when the referring file says so. A type the referring service
// defines is its own, whoever else has one of the name; one imported from outside is not the project's; and
// one no import brings in is a name, not evidence of where the type lives (`Node` is tree-sitter's whatever
// the project calls its own types). A type in another language is another type.
pub(super) fn resolve_type(t: &TypeRef, idx: &Indexes) -> Option<String> {
    let definers = idx.type_services.get(&(t.family, t.type_name.clone()))?;
    if definers.contains(&t.service) || idx.external.get(&t.file).is_some_and(|e| e.contains(&t.type_name)) {
        return None;
    }
    let from = match binding(idx, &t.file, &t.type_name) {
        Some(Landing::External) => return None,
        Some(Landing::Project(from)) => from,
        // a glob brought the whole of a module in
        None => idx.wildcard_imports.get(&t.file).cloned().unwrap_or_default(),
    };
    let target = match definers.intersection(&from).collect::<Vec<_>>()[..] {
        [one] => one.clone(),
        _ => return None,
    };
    // a crate the referring one is not built against is no dependency, whatever names it
    t.nameable.as_ref().map_or(true, |open| open.contains(&target)).then_some(target)
}

// does a call qualifier (`billing`, `crate::billing`, `self.billing`) name the given service?
// Matched on path segments, so common receivers like `self`/`this` never match a service by accident.
pub fn qualifier_names_service(qualifier: &str, service: &str) -> bool {
    qualifier
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .any(|seg| !seg.is_empty() && seg == service)
}
