use super::manifests::{manifest_identities, manifest_identity};
use super::services::assign;
use crate::languages::Language;
use crate::model::{FileCache, Import};
use crate::paths::{module_segments, names_project, path_str};
use crate::par;
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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
}

// a project-defined type named in a signature: a dependency the call map
// cannot see, because using a type is not calling a function
pub(super) struct TypeRef {
    pub(super) service: String,
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) type_name: String,
}

pub(super) struct Indexes {
    pub(super) def_services: BTreeMap<String, BTreeSet<String>>,
    // (owning type, method) -> services. The precise address of a method, so a
    // call through a typed receiver resolves without guessing.
    pub(super) method_services: BTreeMap<(String, String), BTreeSet<String>>,
    // type name -> services defining it
    pub(super) type_services: BTreeMap<String, BTreeSet<String>>,
    // module identity a qualifier can name: a go `package`, a c++ `namespace`,
    // a rust `mod`, a file stem, a facade directory
    pub(super) module_services: BTreeMap<String, BTreeSet<String>>,
    // project identity from a manifest (crate name, go module path, npm name)
    pub(super) project_services: BTreeMap<String, BTreeSet<String>>,
    // file -> imported name -> services that name was imported from
    pub(super) imports: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    // file -> imported name -> where that import lands, when its path says so
    // exactly (a go module path, a relative path). It outranks `imports`, whose
    // per-segment matching cannot tell two services' `store` packages apart.
    pub(super) exact_imports: BTreeMap<String, BTreeMap<String, Landing>>,
    pub(super) wildcard_imports: BTreeMap<String, BTreeSet<String>>,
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
) -> Indexes {
    let mut idx = Indexes {
        def_services: BTreeMap::new(),
        method_services: BTreeMap::new(),
        type_services: BTreeMap::new(),
        module_services: BTreeMap::new(),
        project_services: project_identities(root, matchers),
        imports: BTreeMap::new(),
        exact_imports: BTreeMap::new(),
        calls: Vec::new(),
        type_refs: Vec::new(),
        wildcard_imports: BTreeMap::new(),
    };

    // pass 1: definitions, types and module identities
    let mut places = Places::default();
    for cache in caches {
        let rel = path_str(&cache.rel_path);
        let services = assign(matchers, &rel);
        places.add(&rel, &services);
        for s in &services {
            for f in &cache.funcs {
                idx.def_services.entry(f.name.clone()).or_default().insert(s.clone());
                if let Some(owner) = &f.owner {
                    idx.method_services
                        .entry((owner.clone(), f.name.clone()))
                        .or_default()
                        .insert(s.clone());
                }
            }
            for t in &cache.types {
                idx.type_services.entry(t.name.clone()).or_default().insert(s.clone());
                // a type name is also a qualifier (`Client::new`)
                idx.module_services.entry(t.name.clone()).or_default().insert(s.clone());
            }
            for m in &cache.modules {
                idx.module_services.entry(m.clone()).or_default().insert(s.clone());
            }
            // the file stem, and the directory a facade file stands for
            if let Some(stem) = cache.rel_path.file_stem().and_then(|x| x.to_str()) {
                idx.module_services.entry(stem.to_string()).or_default().insert(s.clone());
                if matches!(stem, "__init__" | "index" | "mod" | "lib") {
                    if let Some(dir) = cache
                        .rel_path
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|d| d.to_str())
                    {
                        idx.module_services.entry(dir.to_string()).or_default().insert(s.clone());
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
            let mut from: BTreeSet<String> = BTreeSet::new();
            for seg in module_segments(&imp.module) {
                if let Some(svcs) = idx.module_services.get(seg) {
                    from.extend(svcs.iter().cloned());
                }
            }
            for (id, svcs) in &idx.project_services {
                if names_project(&imp.module, id) {
                    from.extend(svcs.iter().cloned());
                }
            }
            // `use crate::{scan, render}` binds names that are themselves modules
            for n in &imp.names {
                if let Some(svcs) = idx.module_services.get(n.as_str()) {
                    from.extend(svcs.iter().cloned());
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

        let mut calls = Vec::new();
        for c in &cache.calls {
            for s in &services {
                calls.push(OwnedCall {
                    service: s.clone(),
                    file: rel.clone(),
                    line: c.line,
                    name: c.name.clone(),
                    qualifier: c.qualifier.clone(),
                    recv_type: c.recv_type.clone(),
                    typed,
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
                    for s in &services {
                        type_refs.push(TypeRef {
                            service: s.clone(),
                            file: rel.clone(),
                            line: f.line,
                            type_name: t.clone(),
                        });
                    }
                }
            }
        }
        (rel, bound, exact, wildcard, calls, type_refs)
    });
    for (rel, bound, exact, wildcard, calls, type_refs) in per_file {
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
// cross-*project* import resolvable: the name it imports is a package name, not a path in this repo.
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
        if !services.is_empty() {
            out.entry(id).or_default().extend(services);
        }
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

// Attribute one call to a target service, with the evidence that did it. Typed languages need positive
// evidence; a bare name defined in one other service counts only for untyped ones, flagged `name-only`.
pub(super) fn resolve_call(call: &OwnedCall, idx: &Indexes) -> Result<(String, Via), (String, Vec<String>)> {
    let definers = idx.def_services.get(&call.name);
    let others = |set: &BTreeSet<String>| -> Vec<String> {
        set.iter().filter(|s| **s != call.service).cloned().collect()
    };

    // the receiver's declared type addresses the method exactly
    if let Some(ty) = &call.recv_type {
        if let Some(svcs) = idx.method_services.get(&(ty.clone(), call.name.clone())) {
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
            if let Some(svcs) = idx.module_services.get(seg) {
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
            if names_project(q, id) {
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

    // untyped languages only: a single definer, on the name alone
    if !call.typed && defined_elsewhere.len() == 1 {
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

// does a call qualifier (`billing`, `crate::billing`, `self.billing`) name the given service?
// Matched on path segments, so common receivers like `self`/`this` never match a service by accident.
pub fn qualifier_names_service(qualifier: &str, service: &str) -> bool {
    qualifier
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .any(|seg| !seg.is_empty() && seg == service)
}
