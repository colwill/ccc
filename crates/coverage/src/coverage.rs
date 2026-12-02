use crate::conventions::{is_test_code, is_test_fn_name, is_test_path};
use crate::paths::{module_segments, names_project, path_str};
use crate::contracts::ContractIndex;
use crate::extract::{normalize_type, returned_by_callee, TOP_LEVEL};
use crate::languages::Language;
use crate::model::{FileCache, Func};
use crate::par;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// `tested_by` is evidence, not an exhaustive index - a helper called by
// hundreds of tests would otherwise dominate the report
pub const MAX_TESTED_BY: usize = 25;

// file stems that stand for their directory rather than for themselves
const FACADE_STEMS: &[&str] = &["__init__", "index", "mod"];
// how many facades an import is chased through (`__main__` -> package
// `__init__` -> the module that defines the name)
const MAX_FACADE_HOPS: usize = 3;
// Path segments that name a position relative to the caller rather than
// another module: `self.x()`, `super::x()`, `crate::a::x()`. They are stripped
// before the external test, which is what keeps a Rust `mod tests` calling
// `super::parse` matched against the `parse` above it instead of read as a
// call leaving the project.
const RELATIVE_BASES: &[&str] = &["self", "Self", "this", "cls", "super", "crate"];
// Generic path segments, excluded so `src::foo` cannot name every file in the
// tree. Kept in step with the same list in `insights::build_graph`.
const GENERIC_DIRS: &[&str] = &[
    "src", "pkg", "internal", "cmd", "app", "lib", "test", "tests", "include",
];

// How a test reference was tied to the definition it covers. Declared
// strongest first, which is the order `tested_by` lists them in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Evidence {
    // a recorded run saw the test execute the definition - see `observed`
    Observed,
    // the receiver's declared type addresses the method exactly
    ReceiverType,
    // the definition is in the file the test calls from
    SameFile,
    // the definition shares the caller's package scope: a go package or a c#
    // namespace spread over the files of one directory
    SamePackage,
    // the test's file imports the name from the defining file
    Import,
    // a qualifier segment names the defining file's module, type, stem or dir
    Qualifier,
    // the call goes through an rpc's generated stub, which reaches the rpc and
    // whatever implements it, in any language - see `contracts`
    Rpc,
    // untyped language, and the name has exactly one definition in the project
    NameOnly,
}

impl Evidence {
    pub fn label(self) -> &'static str {
        match self {
            Evidence::Observed => "observed",
            Evidence::ReceiverType => "receiver-type",
            Evidence::SameFile => "same-file",
            Evidence::SamePackage => "same-package",
            Evidence::Import => "import",
            Evidence::Qualifier => "qualifier",
            Evidence::Rpc => "rpc",
            Evidence::NameOnly => "name-only",
        }
    }
}

// A test function, addressed well enough for a runner to select it and for an
// editor to open it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct TestSite {
    pub name: String,
    pub file: String,
    pub line: usize,
    pub language: &'static str,
}

// One test, and how it was tied to the definition it covers.
#[derive(Clone, Debug)]
pub struct TestRef {
    pub site: TestSite,
    pub evidence: Evidence,
    // how many times a recorded run saw the test run the definition - `None` for static evidence and uncounted records
    pub calls: Option<u64>,
}

// A definition: (index into `caches`, index into that file's `funcs`).
pub type DefId = (usize, usize);

// what one test call reaches and the evidence that tied it - `None` when it leaves the project
type Reached = Option<(Vec<DefId>, Evidence)>;

pub struct CoverageIndex {
    covering: BTreeMap<DefId, Vec<TestRef>>,
    // definitions reached only from a test file's top level. Not a selectable
    // test, so it names nothing, but it is still a test reference - which is
    // what the `tested` flag has always keyed off.
    touched: BTreeSet<DefId>,
    // every distinct test function in the map, whether or not its calls
    // resolved: the denominator for "just run everything"
    total_tests: usize,
    // test calls dropped as leaving the project, reported so the gating is
    // auditable rather than silent
    external_calls: usize,
    // fixtures a recorded run saw execute each definition - kept apart from `covering` so the call-graph walk stays static
    observed: BTreeMap<DefId, Vec<TestRef>>,
    // definitions that are test code. A test is the coverage, never something
    // covered, so neither the source nor a recorded run ties a test to one.
    test_code: BTreeSet<DefId>,
}

impl CoverageIndex {
    // The tests covering one definition, strongest evidence first, capped.
    pub fn covering(&self, def: DefId) -> &[TestRef] {
        self.covering.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // every test tied to a definition - the fixtures a run saw execute it, then the tests the source shows, capped
    pub fn tested_by(&self, def: DefId) -> Vec<TestRef> {
        let seen = self.observed.get(&def).map(|v| &v[..]).unwrap_or_default();
        let mut refs = seen.to_vec();
        refs.extend(self.covering(def).iter().filter(|r| !seen.iter().any(|s| s.site == r.site)).cloned());
        refs.truncate(MAX_TESTED_BY);
        refs
    }

    // Does any test reference this definition at all? True for a definition
    // reached only from file-level test setup, which names no test.
    pub fn is_covered(&self, def: DefId) -> bool {
        self.covering.contains_key(&def) || self.touched.contains(&def) || self.observed.contains_key(&def)
    }

    // a recorded run's fixtures, each one the strongest evidence there is - it ran the definition
    pub fn observe(&mut self, observed: &crate::observed::Observed) {
        for (&def, fixtures) in &observed.ran {
            if self.test_code.contains(&def) {
                continue;
            }
            let mut refs: Vec<TestRef> = fixtures
                .iter()
                .map(|&f| TestRef { site: observed.fixtures[f].site(), evidence: Evidence::Observed, calls: observed.calls(def, f) })
                .collect();
            refs.sort_by(|x, y| (&x.site.file, &x.site.name).cmp(&(&y.site.file, &y.site.name)));
            self.observed.insert(def, refs);
        }
    }

    pub fn total_tests(&self) -> usize {
        self.total_tests
    }

    pub fn external_calls(&self) -> usize {
        self.external_calls
    }
}

// The rust crates the manifests declare, each by the name code calls it (`my-crate` is `my_crate`), with
// its root file - `src/lib.rs`, else `src/main.rs` - and which rust files sit beneath it.
#[derive(Default)]
pub struct Crates {
    pub roots: BTreeMap<String, usize>,
    // per file, the crate whose manifest is nearest above it; `None` for anything but rust
    pub of: Vec<Option<String>>,
}

impl Crates {
    fn find(caches: &[FileCache], projects: &[(String, String)]) -> Crates {
        let by_path: BTreeMap<String, usize> =
            caches.iter().enumerate().map(|(i, c)| (path_str(&c.rel_path), i)).collect();
        let mut roots = BTreeMap::new();
        let mut dirs: Vec<(&str, String)> = Vec::new();
        for (id, dir) in projects {
            let under = |f: &str| if dir.is_empty() { f.to_string() } else { format!("{dir}/{f}") };
            let Some(&root) = ["src/lib.rs", "src/main.rs"].iter().find_map(|f| by_path.get(&under(f))) else {
                continue;
            };
            let name = id.replace('-', "_");
            roots.insert(name.clone(), root);
            dirs.push((dir.as_str(), name));
        }
        // the deepest manifest above a file is the one that builds it
        dirs.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
        let of = caches
            .iter()
            .map(|c| {
                if c.language != Language::Rust {
                    return None;
                }
                let p = path_str(&c.rel_path);
                dirs.iter()
                    .find(|(d, _)| d.is_empty() || p.strip_prefix(d).is_some_and(|r| r.starts_with('/')))
                    .map(|(_, n)| n.clone())
            })
            .collect();
        Crates { roots, of }
    }

    // The crate a path starts at: `my_crate::x` that crate, `crate::x` the one `file` is in
    pub fn named(&self, file: usize, path: &str) -> Option<&str> {
        let first = module_segments(path).next()?;
        if first == "crate" {
            return self.of.get(file)?.as_deref();
        }
        self.roots.get_key_value(first).map(|(k, _)| k.as_str())
    }

    pub fn holds(&self, krate: &str, file: usize) -> bool {
        self.of.get(file).and_then(|k| k.as_deref()) == Some(krate)
    }
}

// Keep what `keep` accepts, when it accepts anything, and say whether it did: a narrowing that would empty
// the list is evidence of nothing, so the list stands.
pub(crate) fn narrow<T>(v: &mut Vec<T>, keep: impl Fn(&T) -> bool) -> bool {
    if v.iter().any(&keep) {
        v.retain(keep);
        return true;
    }
    false
}

// Every name a qualifier could use to reach a file: its stem, the modules it declares, its types and dirs,
// and for a crate's root the crate's own name. Shared with the call graph so a qualifier means the same to
// both.
pub(crate) fn file_aliases(caches: &[FileCache], crates: &Crates) -> Vec<BTreeSet<String>> {
    let mut aliases: Vec<BTreeSet<String>> = caches
        .iter()
        .map(|c| {
            let mut set: BTreeSet<String> = BTreeSet::new();
            set.insert(stem_of(c).to_string());
            set.extend(c.modules.iter().cloned());
            set.extend(c.types.iter().map(|t| t.name.clone()));
            if let Some(parent) = c.rel_path.parent() {
                for comp in parent.components() {
                    if let Some(d) = comp.as_os_str().to_str() {
                        if !GENERIC_DIRS.contains(&d) {
                            set.insert(d.to_string());
                        }
                    }
                }
            }
            set.remove("");
            set
        })
        .collect();
    // `my_crate::parse()` names the crate's root, wherever the call is made from
    for (name, &root) in &crates.roots {
        aliases[root].insert(name.clone());
    }
    aliases
}

// Per file: which name was imported from which files. Shared with the call
// graph for the same reason as `file_aliases`.
pub(crate) fn imported_names(caches: &[FileCache], crates: &Crates) -> Vec<BTreeMap<String, BTreeSet<usize>>> {
    let stems: Vec<&str> = caches.iter().map(stem_of).collect();
    let mut stem_files: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, s) in stems.iter().enumerate() {
        stem_files.entry(s).or_default().push(i);
    }
    // a crate is imported under its own name, from its root: `use my_crate::parse`
    for (name, &root) in &crates.roots {
        stem_files.entry(name.as_str()).or_default().push(root);
    }
    // a facade is imported under its directory
    for (i, c) in caches.iter().enumerate() {
        if !FACADE_STEMS.contains(&stems[i]) {
            continue;
        }
        if let Some(dir) = c
            .rel_path
            .parent()
            .and_then(Path::file_name)
            .and_then(|d| d.to_str())
        {
            stem_files.entry(dir).or_default().push(i);
        }
    }
    // a file's own imports read nothing but the stems, so every file's are worked out at once
    let mut imported: Vec<BTreeMap<String, BTreeSet<usize>>> = par::map(caches.len(), |a| {
        let mut own: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        let files_named = |s: &str| {
            stem_files
                .get(s)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&b| b != a)
                .collect::<Vec<usize>>()
        };
        for imp in &caches[a].imports {
            // `use crate::x` / `use my_crate::x`: the path starts at a crate, which is not a module on the way
            let krate = crates.named(a, &imp.module);
            let mut segs: Vec<&str> = module_segments(&imp.module).collect();
            if krate.is_some() && !segs.is_empty() {
                segs.remove(0);
            }
            // The last segment names the module the statement actually reaches;
            // the ones before it are the packages on the way there. Preferring
            // it keeps `from mypkg.cli import main` pointed at `cli.py` even
            // when the package root defines a `main` of its own. Earlier
            // segments still get their say when the last matches nothing, which
            // is what carries a C++ `#include "foo/bar.h"` to `bar`.
            let mut targets: BTreeSet<usize> = match (segs.last(), krate) {
                (Some(s), _) => files_named(s).into_iter().collect(),
                // nothing after the crate: its root's surface
                (None, Some(k)) => crates.roots.get(k).copied().filter(|&b| b != a).into_iter().collect(),
                (None, None) => BTreeSet::new(),
            };
            if targets.is_empty() {
                targets.extend(segs.iter().flat_map(|s| files_named(s)));
            }
            // `from pkg import cli` binds a name that is itself a module
            targets.extend(imp.names.iter().flat_map(|n| files_named(n)));
            // a module path inside a crate stays inside it - two crates' `parse.rs` are different modules
            if let Some(k) = krate.or(crates.of[a].as_deref()) {
                let inside: BTreeSet<usize> = targets.iter().copied().filter(|&b| crates.holds(k, b)).collect();
                if !inside.is_empty() {
                    targets = inside;
                }
            }
            for name in &imp.names {
                own.entry(name.clone()).or_default().extend(&targets);
            }
            // An import that binds no names is not empty of meaning - it makes
            // a whole file's surface available instead of picking from it. A C
            // or C++ `#include` is the case that matters most, since the
            // language has no other import form. The single-candidate rule
            // still applies, so widening what is available cannot invent an
            // ambiguous match.
            if imp.names.is_empty() {
                for &b in &targets {
                    for f in &caches[b].funcs {
                        own.entry(f.name.clone()).or_default().insert(b);
                    }
                }
            }
        }
        own
    });
    // Chase each binding through the facades it passes: the name `__main__.py`
    // imported from `mypkg` is one `mypkg/__init__.py` imported from
    // `mypkg/cli.py`, and the definition is in the latter.
    // only a binding whose source imports the same name can grow, and rounds add no names - found in parallel up front
    let growing: Vec<Vec<String>> = par::map(caches.len(), |a| {
        imported[a]
            .iter()
            .filter(|(name, from)| from.iter().any(|&b| imported[b].contains_key(name.as_str())))
            .map(|(name, _)| name.clone())
            .collect()
    });
    // the rounds keep their file order, so each still sees what earlier files gained within it
    for _ in 0..MAX_FACADE_HOPS {
        let mut grew = false;
        for (a, names) in growing.iter().enumerate() {
            for name in names {
                let hops: BTreeSet<usize> = imported[a][name]
                    .iter()
                    .filter_map(|&b| imported[b].get(name))
                    .flatten()
                    .copied()
                    .filter(|&b| b != a)
                    .collect();
                let Some(reached) = imported[a].get_mut(name) else { continue };
                let before = reached.len();
                reached.extend(hops);
                grew |= reached.len() != before;
            }
        }
        if !grew {
            break;
        }
    }
    imported
}

fn stem_of(c: &FileCache) -> &str {
    c.rel_path.file_stem().and_then(|s| s.to_str()).unwrap_or("")
}

// What a qualifier can name, what each file imports from where, and what each function returns - built once
// for the graph and coverage alike
pub struct Reach {
    pub aliases: Vec<BTreeSet<String>>,
    pub imported: Vec<BTreeMap<String, BTreeSet<usize>>>,
    pub crates: Crates,
    // the manifests' identities (crate, go module, npm name), so an integration test calling
    // `mycrate::parse` is understood as staying inside the project
    pub project_ids: BTreeSet<String>,
    // function name -> what each definition of it returns, where that is one type
    returns: BTreeMap<String, Vec<Returned>>,
    families: Vec<&'static str>,
}

struct Returned {
    file: usize,
    owner: Option<String>,
    ty: String,
}

impl Reach {
    // `projects`: each manifest's identity and the directory it governs, as `changes::manifest_identities`
    // finds them. Empty is fine: crate paths then resolve by file name alone.
    pub fn of(caches: &[FileCache], projects: &[(String, String)]) -> Reach {
        let crates = Crates::find(caches, projects);
        Reach {
            aliases: file_aliases(caches, &crates),
            imported: imported_names(caches, &crates),
            returns: return_types(caches),
            families: caches.iter().map(|c| c.language.family()).collect(),
            project_ids: projects.iter().map(|(id, _)| id.clone()).collect(),
            crates,
        }
    }

    // A call's receiver as a type name: as the extractor wrote it, or - for a local bound to a call's result
    // (`let f = make_fees()`) - what that callee returns. `None` when the callee, or its return type, is not
    // known: an unknown receiver, which is not the same as one from outside the project.
    pub fn receiver<'r>(&'r self, file: usize, recv: &'r str) -> Option<&'r str> {
        let Some(callee) = returned_by_callee(recv) else { return Some(recv) };
        let (qualifier, name) = match callee.rfind(['.', ':']) {
            Some(i) => (Some(callee[..i].trim_end_matches(':')), &callee[i + 1..]),
            None => (None, callee),
        };
        let family = self.families[file];
        let mut defs: Vec<&Returned> =
            self.returns.get(name)?.iter().filter(|r| self.families[r.file] == family).collect();
        match qualifier.map(last_name) {
            // `Fees::build()` / `Fees.create()`: the type's own function
            Some(q) if q.starts_with(|c: char| c.is_ascii_uppercase()) => {
                defs.retain(|r| r.owner.as_deref() == Some(q));
            }
            // `billing.Open()` / `fees::make()`: the module or package the qualifier names, and nothing
            // when it names none - `client.make()` is a call on a local whose type is not known
            Some(q) => {
                if !narrow(&mut defs, |r| self.aliases[r.file].contains(q)) {
                    return None;
                }
            }
            // `make_fees()`: the one beside the call, else the one this file imports, else the only one
            None => {
                let imported = self.imported[file].get(name);
                if !narrow(&mut defs, |r| r.file == file)
                    && !narrow(&mut defs, |r| imported.is_some_and(|s| s.contains(&r.file)))
                    && defs.len() > 1
                {
                    return None;
                }
            }
        }
        let ty = defs.first()?.ty.as_str();
        defs.iter().all(|r| r.ty == ty).then_some(ty)
    }

    // The files a crate's root makes `name` reachable from: the root itself, and wherever it re-exports it from
    pub fn crate_surface(&self, krate: &str, name: &str) -> BTreeSet<usize> {
        let Some(&root) = self.crates.roots.get(krate) else { return BTreeSet::new() };
        let mut out = self.imported[root].get(name).cloned().unwrap_or_default();
        out.insert(root);
        out
    }
}

// the last name in a path - `Fees` in `billing::Fees`
fn last_name(path: &str) -> &str {
    module_segments(path).last().unwrap_or(path)
}

// every function whose return type names one type, by function name
fn return_types(caches: &[FileCache]) -> BTreeMap<String, Vec<Returned>> {
    let mut out: BTreeMap<String, Vec<Returned>> = BTreeMap::new();
    for (fi, c) in caches.iter().enumerate() {
        for f in &c.funcs {
            if let Some(ty) = returned_type(f, c.language) {
                out.entry(f.name.clone()).or_default().push(Returned { file: fi, owner: f.owner.clone(), ty });
            }
        }
    }
    out
}

// The type a call to `f` hands back, by the name a definition is looked up under: `Self` is the owner, go's
// `(value, error)` the value. A tuple anywhere else is several values, so it names no one type.
fn returned_type(f: &Func, lang: Language) -> Option<String> {
    let raw = f.ret.as_deref()?.trim().trim_start_matches("->").trim();
    // zig's error union (`!Fees`, `Error!Fees`) and odin's pointer (`^Fees`) wrap what is returned
    let raw = raw.rsplit('!').next().unwrap_or(raw).trim_start_matches(['^', '?']);
    let raw = raw.trim_matches(['"', '\'']).trim();
    let raw = match raw.strip_prefix('(') {
        Some(list) if lang == Language::Go => list.split(',').next()?.split_whitespace().last()?,
        Some(list) if list.contains(',') => return None,
        _ => raw,
    };
    let ty = normalize_type(raw);
    if ty == "Self" {
        return f.owner.clone();
    }
    let named = ty.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && ty.chars().all(|c| c.is_alphanumeric() || c == '_');
    named.then_some(ty)
}

// Build the coverage relation. `projects` are the manifests' identities with the directory each governs -
// see `Reach::of`.
pub fn build(caches: &[FileCache], projects: &[(String, String)], contracts: &ContractIndex) -> CoverageIndex {
    let reach = Reach::of(caches, projects);
    let index = build_over(caches, contracts, &reach);
    // the tables are large and the caller only wants the index
    std::thread::spawn(move || drop(reach));
    index
}

// `build`, through tables the caller already holds
pub fn build_over(caches: &[FileCache], contracts: &ContractIndex, reach: &Reach) -> CoverageIndex {
    let (aliases, imported, project_ids) = (&reach.aliases, &reach.imported, &reach.project_ids);
    let alias_any: BTreeSet<&str> = aliases.iter().flatten().map(String::as_str).collect();

    let mut by_name: BTreeMap<&str, Vec<DefId>> = BTreeMap::new();
    let mut by_file_name: BTreeMap<(usize, &str), Vec<DefId>> = BTreeMap::new();
    let mut by_owner: BTreeMap<(&str, &str), Vec<DefId>> = BTreeMap::new();
    // every type the project defines, so a receiver can be told apart from one
    // that belongs to the standard library or a dependency
    let mut project_types: BTreeSet<&str> = BTreeSet::new();
    for (fi, c) in caches.iter().enumerate() {
        for t in &c.types {
            project_types.insert(t.name.as_str());
        }
        for (ki, f) in c.funcs.iter().enumerate() {
            by_name.entry(f.name.as_str()).or_default().push((fi, ki));
            by_file_name
                .entry((fi, f.name.as_str()))
                .or_default()
                .push((fi, ki));
            if let Some(owner) = f.owner.as_deref() {
                project_types.insert(owner);
                by_owner
                    .entry((owner, f.name.as_str()))
                    .or_default()
                    .push((fi, ki));
            }
        }
    }

    let families: Vec<&'static str> = caches.iter().map(|c| c.language.family()).collect();
    let dirs: Vec<String> = caches
        .iter()
        .map(|c| {
            c.rel_path
                .parent()
                .map(path_str)
                .unwrap_or_default()
        })
        .collect();
    let tables = Tables {
        aliases,
        alias_any: &alias_any,
        imported,
        by_name: &by_name,
        by_file_name: &by_file_name,
        by_owner: &by_owner,
        project_types: &project_types,
        project_ids,
        families: &families,
        dirs: &dirs,
        reach,
    };
    // every file's test calls resolved at once - folding them in below is order-free, sets and a count and a minimum
    let resolved: Vec<Vec<(usize, Reached)>> = par::map(caches.len(), |a| {
        let c = &caches[a];
        let file_is_test = is_test_path(&path_str(&c.rel_path));
        c.calls
            .iter()
            .enumerate()
            .filter(|(_, call)| file_is_test || call.test_ctx || is_test_fn_name(&call.caller))
            .map(|(ci, call)| {
                // An rpc is the one call that crosses runtime families on
                // purpose: a python test through the stub exercises the go
                // handler behind it. Settled before `resolve`, whose family
                // rule would refuse it.
                let rpc = contracts
                    .caller(a, ci)
                    .map(|link| (contracts.targets(link.contract), Evidence::Rpc));
                let matched = rpc.or_else(|| resolve(
                    Site {
                        file: a,
                        name: call.name.as_str(),
                        qualifier: call.qualifier.as_deref(),
                        recv_type: call.recv_type.as_deref().and_then(|r| reach.receiver(a, r)),
                        typed: c.language.is_typed(),
                        package_scoped: c.language.package_scoped(),
                    },
                    &tables,
                ));
                (ci, matched)
            })
            .collect()
    });

    let mut hits: BTreeMap<DefId, BTreeMap<TestSite, Evidence>> = BTreeMap::new();
    let mut touched: BTreeSet<DefId> = BTreeSet::new();
    let mut tests: BTreeSet<(usize, &str)> = BTreeSet::new();
    let mut external_calls = 0usize;
    let test_code = test_defs(caches);

    for ((a, c), found) in caches.iter().enumerate().zip(resolved) {
        let path = path_str(&c.rel_path);
        for (ci, matched) in found {
            let call = &c.calls[ci];
            let selectable = call.caller != TOP_LEVEL;
            if selectable {
                tests.insert((a, call.caller.as_str()));
            }
            let Some((defs, evidence)) = matched else {
                external_calls += 1;
                continue;
            };
            // a helper beside the tests, or another test, is not covered by this one
            let defs: Vec<DefId> = defs.into_iter().filter(|d| !test_code.contains(d)).collect();
            if defs.is_empty() {
                continue;
            }
            if !selectable {
                touched.extend(defs);
                continue;
            }
            // the line the test is defined on, not the line of the call
            let line = c
                .funcs
                .iter()
                .find(|f| f.name == call.caller)
                .map(|f| f.line)
                .unwrap_or(call.line);
            let site = TestSite {
                name: call.caller.clone(),
                file: path.clone(),
                line,
                language: c.language.as_str(),
            };
            for def in defs {
                // one test can reach a definition several ways; keep the
                // strongest, so a listed row never understates its own evidence
                let slot = hits.entry(def).or_default().entry(site.clone());
                slot.and_modify(|e| *e = (*e).min(evidence)).or_insert(evidence);
            }
        }
    }

    let covering = hits
        .into_iter()
        .map(|(def, sites)| {
            let mut refs: Vec<TestRef> = sites
                .into_iter()
                .map(|(site, evidence)| TestRef { site, evidence, calls: None })
                .collect();
            refs.sort_by(|x, y| {
                (x.evidence, &x.site.file, &x.site.name).cmp(&(y.evidence, &y.site.file, &y.site.name))
            });
            refs.truncate(MAX_TESTED_BY);
            (def, refs)
        })
        .collect();

    CoverageIndex {
        covering,
        touched,
        total_tests: tests.len(),
        external_calls,
        observed: BTreeMap::new(),
        test_code,
    }
}

// every definition that is itself test code, by the one rule the reports share
fn test_defs(caches: &[FileCache]) -> BTreeSet<DefId> {
    let mut out = BTreeSet::new();
    for (fi, c) in caches.iter().enumerate() {
        let path = path_str(&c.rel_path);
        for (ki, f) in c.funcs.iter().enumerate() {
            if is_test_code(&path, f.test_ctx, &f.name) {
                out.insert((fi, ki));
            }
        }
    }
    out
}

struct Site<'a> {
    file: usize,
    name: &'a str,
    qualifier: Option<&'a str>,
    recv_type: Option<&'a str>,
    typed: bool,
    package_scoped: bool,
}

struct Tables<'a> {
    aliases: &'a [BTreeSet<String>],
    alias_any: &'a BTreeSet<&'a str>,
    imported: &'a [BTreeMap<String, BTreeSet<usize>>],
    by_name: &'a BTreeMap<&'a str, Vec<DefId>>,
    by_file_name: &'a BTreeMap<(usize, &'a str), Vec<DefId>>,
    by_owner: &'a BTreeMap<(&'a str, &'a str), Vec<DefId>>,
    project_types: &'a BTreeSet<&'a str>,
    project_ids: &'a BTreeSet<String>,
    families: &'a [&'static str],
    // the directory each file sits in, for package-scoped languages
    dirs: &'a [String],
    reach: &'a Reach,
}

// The definitions one test call covers, and the evidence that tied them. `None`: the call leaves the
// project (counted, not ignored); `Some(empty)`: it stays in but matched nothing - unresolved internal.
fn resolve(site: Site, t: &Tables) -> Option<(Vec<DefId>, Evidence)> {
    let family = t.families[site.file];
    let same_family = |defs: &[DefId]| -> Vec<DefId> {
        defs.iter()
            .copied()
            .filter(|&(b, _)| t.families[b] == family)
            .collect()
    };

    // The receiver's declared type addresses the method exactly. A receiver
    // the project never defines is something it got from elsewhere - an
    // `RwLock`, a `String` - and a method on it is not this project's function
    // however the name reads.
    if let Some(ty) = site.recv_type {
        if !t.project_types.contains(ty) {
            return None;
        }
        if let Some(defs) = t.by_owner.get(&(ty, site.name)) {
            let hits = same_family(defs);
            if !hits.is_empty() {
                return Some((hits, Evidence::ReceiverType));
            }
        }
        // a project type whose method is not indexed under it: fall through to
        // the weaker rules rather than claiming the call left the project
    }

    // What the qualifier names, once the parts that point back at the caller
    // are stripped. Nothing left means the call is effectively unqualified.
    let segs: Vec<&str> = site
        .qualifier
        .map(|q| {
            module_segments(q)
                .filter(|s| !RELATIVE_BASES.contains(s))
                .collect()
        })
        .unwrap_or_default();
    if !segs.is_empty() {
        let internal = segs.iter().any(|s| t.alias_any.contains(*s))
            || t.project_ids.iter().any(|id| {
                segs.iter().any(|s| *s == id) || site.qualifier.is_some_and(|q| names_project(q, id))
            });
        // `std::fs::write`, `tokio::spawn`: the qualifier names nothing in this
        // project, so whatever it calls is not defined here
        if !internal {
            return None;
        }
    }

    let candidates = t.by_name.get(site.name).map(|v| same_family(v)).unwrap_or_default();
    if candidates.is_empty() {
        return Some((Vec::new(), Evidence::NameOnly));
    }
    // A path that starts at a crate (`my_crate::parse()`, `crate::parse()`) reaches what that crate's root
    // defines or re-exports - the way an integration test under `tests/` calls into its crate.
    let krate = site.qualifier.and_then(|q| t.reach.crates.named(site.file, q));
    let through_root = |k: &str| -> Option<DefId> {
        let surface = t.reach.crate_surface(k, site.name);
        match candidates.iter().filter(|(b, _)| surface.contains(b)).collect::<Vec<_>>()[..] {
            [one] => Some(*one),
            _ => None,
        }
    };

    if segs.is_empty() {
        // an unqualified call next to the definition it names
        if let Some(defs) = t.by_file_name.get(&(site.file, site.name)) {
            let hits = same_family(defs);
            if !hits.is_empty() {
                return Some((hits, Evidence::SameFile));
            }
        }
        // a language whose package scope is the directory: the rest of the
        // package is in scope without an import, which is how a go test file
        // beside the code calls into it
        if site.package_scoped {
            let hits: Vec<DefId> = candidates
                .iter()
                .copied()
                .filter(|&(b, _)| t.dirs[b] == t.dirs[site.file])
                .collect();
            if !hits.is_empty() {
                return Some((hits, Evidence::SamePackage));
            }
        }
        // the name was imported from exactly one file that defines it
        let hits: Vec<DefId> = candidates
            .iter()
            .copied()
            .filter(|&(b, _)| {
                t.imported[site.file]
                    .get(site.name)
                    .is_some_and(|s| s.contains(&b))
            })
            .collect();
        if let [one] = hits[..] {
            return Some((vec![one], Evidence::Import));
        }
        // Untyped languages have nothing better than the name, so a name with
        // exactly one definition in the project is allowed to stand for it.
        // Typed languages do not get this: it is the rule that invented edges
        // for stdlib names colliding with project functions.
        if !site.typed {
            if let [one] = candidates[..] {
                return Some((vec![one], Evidence::NameOnly));
            }
        }
        // `crate::parse()`: nothing is left of the qualifier once `crate` is stripped, but it still says where
        if let Some(one) = krate.and_then(through_root) {
            return Some((vec![one], Evidence::Qualifier));
        }
        return Some((Vec::new(), Evidence::NameOnly));
    }

    // a qualifier segment naming the file the definition lives in. More than
    // one file answering to it is ambiguous, and an absent link is better than
    // a wrong one - unless the path names a crate, which settles which file.
    let mut hits: Vec<DefId> = candidates
        .iter()
        .copied()
        .filter(|&(b, _)| segs.iter().any(|s| t.aliases[b].contains(*s)))
        .collect();
    if let Some(k) = krate {
        narrow(&mut hits, |&(b, _)| t.reach.crates.holds(k, b));
    }
    if let [one] = hits[..] {
        return Some((vec![one], Evidence::Qualifier));
    }
    if let Some(one) = krate.and_then(through_root) {
        return Some((vec![one], Evidence::Qualifier));
    }
    Some((Vec::new(), Evidence::Qualifier))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::Language;
    use crate::scan;
    use std::path::PathBuf;

    // a throwaway directory that cleans up on drop
    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("ccc-cov-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn caches(label: &str, files: &[(&str, &str)]) -> (Dir, Vec<FileCache>) {
        let dir = Dir::new(label);
        for (name, body) in files {
            let to = dir.0.join(name);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(&to, body).unwrap();
        }
        let found = scan::collect_files(&dir.0).unwrap();
        let caches = scan::build_caches(&dir.0, &found);
        (dir, caches)
    }

    fn index(caches: &[FileCache]) -> CoverageIndex {
        build(caches, &[], &ContractIndex::default())
    }

    // A python test through the generated stub exercises the go handler behind it. The family rule
    // refuses that pairing for every other call: without the schema these are two unrelated functions.
    #[test]
    fn a_test_through_an_rpc_stub_covers_the_handler_in_another_language() {
        let (_dir, caches) = caches(
            "rpc",
            &[
                ("proto/billing.proto", "syntax = \"proto3\";\npackage acme.billing.v1;\nmessage CreateInvoiceRequest { string customer = 1; }\nmessage Invoice { string id = 1; }\nservice Billing { rpc CreateInvoice(CreateInvoiceRequest) returns (Invoice); }\n"),
                ("svc/server.go", "package svc\nimport billingv1 \"github.com/acme/gen/acme/billing/v1\"\ntype server struct{}\nfunc (s *server) CreateInvoice(ctx context.Context, req *billingv1.CreateInvoiceRequest) (*billingv1.Invoice, error) {\n\treturn nil, nil\n}\n"),
                (
                    "tests/test_billing.py",
                    "from acme.billing.v1 import billing_pb2_grpc\n\
                     def test_create_invoice(channel):\n\
                     \x20   stub = billing_pb2_grpc.BillingStub(channel)\n\
                     \x20   stub.CreateInvoice(None)\n",
                ),
            ],
        );
        let handler = def(&caches, "svc/server.go", "CreateInvoice");
        let schema = def(&caches, "proto/billing.proto", "CreateInvoice");

        assert!(!index(&caches).is_covered(handler), "no schema index, no link");

        let contracts = ContractIndex::build(&caches, &[]);
        let cov = build(&caches, &[], &contracts);
        for d in [handler, schema] {
            let by: Vec<(&str, &str)> = cov
                .covering(d)
                .iter()
                .map(|r| (r.site.name.as_str(), r.evidence.label()))
                .collect();
            assert_eq!(by, vec![("test_create_invoice", "rpc")]);
        }
    }

    fn def(caches: &[FileCache], file: &str, name: &str) -> (usize, usize) {
        let fi = caches
            .iter()
            .position(|c| path_str(&c.rel_path) == file)
            .unwrap_or_else(|| panic!("no cache for {file}"));
        let ki = caches[fi]
            .funcs
            .iter()
            .position(|f| f.name == name)
            .unwrap_or_else(|| panic!("no fn {name} in {file}"));
        (fi, ki)
    }

    // the reported bug: a Rust test writing a fixture must not be presented as
    // covering a TypeScript method that happens to be called `write`
    #[test]
    fn a_stdlib_call_in_a_rust_test_does_not_cover_a_typescript_method() {
        let (_dir, caches) = caches("a_stdlib_call_in_a_rust_test_does_not_cover_a_typescript_method", &[
            (
                "src/insights.rs",
                "#[cfg(test)]\nmod tests {\n    #[test]\n    fn triggers_follow_the_diff() {\n        std::fs::write(&p, \"x\").unwrap();\n    }\n}\n",
            ),
            (
                "ext/log.ts",
                "export class Log {\n  private write(kind: string, message: string): void {\n    this.channel.appendLine(message);\n  }\n}\n",
            ),
        ]);
        let idx = index(&caches);
        assert!(!idx.is_covered(def(&caches, "ext/log.ts", "write")));
        assert!(idx.external_calls() >= 1, "the std::fs::write call should be counted as external");
    }

    // the same call must not attach to a same-language function either: it
    // leaves the project, so it covers nothing at all
    #[test]
    fn an_external_qualifier_covers_nothing_in_its_own_language() {
        let (_dir, caches) = caches("an_external_qualifier_covers_nothing_in_its_own_language", &[(
            "src/io.rs",
            "pub fn write(p: &str) {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn writes() {\n        std::fs::write(\"a\", \"b\").unwrap();\n    }\n}\n",
        )]);
        let idx = index(&caches);
        assert!(!idx.is_covered(def(&caches, "src/io.rs", "write")));
    }

    // a receiver the project never defines is not this project's method
    #[test]
    fn a_lock_guard_is_not_a_covered_method() {
        let (_dir, caches) = caches("a_lock_guard_is_not_a_covered_method", &[(
            "src/serve.rs",
            "pub struct Map;\nimpl Map {\n    pub fn write(&self) {}\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn opt_in() {\n        let state: std::sync::RwLock<u8> = Default::default();\n        state.write().unwrap();\n    }\n}\n",
        )]);
        let idx = index(&caches);
        assert!(!idx.is_covered(def(&caches, "src/serve.rs", "write")));
    }

    // the dominant genuine case: `mod tests` calling the function above it
    #[test]
    fn a_test_module_covers_the_function_beside_it() {
        let (_dir, caches) = caches("a_test_module_covers_the_function_beside_it", &[(
            "src/parse.rs",
            "pub fn parse(s: &str) -> usize { s.len() }\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn parses_headers() {\n        assert_eq!(parse(\"ab\"), 2);\n    }\n}\n",
        )]);
        let idx = index(&caches);
        let refs = idx.covering(def(&caches, "src/parse.rs", "parse"));
        assert_eq!(refs.len(), 1, "expected one covering test, got {refs:?}");
        assert_eq!(refs[0].site.name, "parses_headers");
        assert_eq!(refs[0].evidence, Evidence::SameFile);
    }

    // `super::parse(..)` names the function above it, not another project
    #[test]
    fn a_relative_qualifier_is_not_external() {
        let (_dir, caches) = caches("a_relative_qualifier_is_not_external", &[(
            "src/parse.rs",
            "pub fn parse(s: &str) -> usize { s.len() }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn parses() {\n        assert_eq!(super::parse(\"ab\"), 2);\n    }\n}\n",
        )]);
        let idx = index(&caches);
        assert!(idx.is_covered(def(&caches, "src/parse.rs", "parse")));
    }

    // a qualifier naming the defining file resolves across files
    #[test]
    fn a_qualifier_naming_the_defining_file_covers_it() {
        let (_dir, caches) = caches("a_qualifier_naming_the_defining_file_covers_it", &[
            ("src/parse.rs", "pub fn parse(s: &str) -> usize { s.len() }\n"),
            (
                "tests/parse_test.rs",
                "#[test]\nfn parses() {\n    assert_eq!(parse::parse(\"ab\"), 2);\n}\n",
            ),
        ]);
        let idx = index(&caches);
        let refs = idx.covering(def(&caches, "src/parse.rs", "parse"));
        assert_eq!(refs.len(), 1, "expected one covering test, got {refs:?}");
        assert_eq!(refs[0].evidence, Evidence::Qualifier);
    }

    // two same-named functions in one family, one qualifier: no link at all
    #[test]
    fn ambiguous_evidence_covers_nothing() {
        let (_dir, caches) = caches("ambiguous_evidence_covers_nothing", &[
            ("src/a/parse.rs", "pub fn run() {}\n"),
            ("src/b/parse.rs", "pub fn run() {}\n"),
            (
                "tests/run_test.rs",
                "#[test]\nfn runs() {\n    parse::run();\n}\n",
            ),
        ]);
        let idx = index(&caches);
        assert!(!idx.is_covered(def(&caches, "src/a/parse.rs", "run")));
        assert!(!idx.is_covered(def(&caches, "src/b/parse.rs", "run")));
    }

    // untyped languages keep the single-definer fallback, labelled as such
    #[test]
    fn an_untyped_language_keeps_the_single_definer_fallback() {
        let (_dir, caches) = caches("an_untyped_language_keeps_the_single_definer_fallback", &[
            ("app/money.py", "def charge(n):\n    return n\n"),
            ("tests/test_money.py", "def test_charge():\n    assert charge(1) == 1\n"),
        ]);
        let idx = index(&caches);
        let refs = idx.covering(def(&caches, "app/money.py", "charge"));
        assert_eq!(refs.len(), 1, "expected one covering test, got {refs:?}");
        assert_eq!(refs[0].evidence, Evidence::NameOnly);
    }

    // a typed language does not: a bare name is not evidence there
    #[test]
    fn a_typed_language_gets_no_name_only_fallback() {
        let (_dir, caches) = caches("a_typed_language_gets_no_name_only_fallback", &[
            ("src/money.go", "package money\n\nfunc Charge(n int) int { return n }\n"),
            (
                "other/thing_test.go",
                "package other\n\nfunc TestCharge(t *testing.T) {\n\tCharge(1)\n}\n",
            ),
        ]);
        let idx = index(&caches);
        assert!(!idx.is_covered(def(&caches, "src/money.go", "Charge")));
    }

    // A test is the coverage, not something covered. A helper in a split-out
    // `tests.rs`, called from the test beside it, used to read as covered.
    #[test]
    fn test_code_is_never_covered() {
        let (_dir, caches) = caches("test_code_is_never_covered", &[
            ("src/parse.rs", "pub fn parse(s: &str) -> usize { s.len() }\n"),
            (
                "src/parse/tests.rs",
                "fn sample() -> &'static str {\n    \"ab\"\n}\n#[test]\nfn parses() {\n    assert_eq!(parse::parse(sample()), 2);\n}\n",
            ),
        ]);
        let idx = index(&caches);
        for name in ["sample", "parses"] {
            let d = def(&caches, "src/parse/tests.rs", name);
            assert!(!idx.is_covered(d), "{name} is test code");
            assert!(idx.tested_by(d).is_empty(), "{name} is test code");
        }
        let refs = idx.covering(def(&caches, "src/parse.rs", "parse"));
        assert_eq!(refs.iter().map(|r| r.site.name.as_str()).collect::<Vec<_>>(), ["parses"], "the code under test still is");
    }

    // file-level setup in a test file is a reference, but names no test
    #[test]
    fn file_level_setup_marks_tested_without_naming_a_test() {
        let (_dir, caches) = caches("file_level_setup_marks_tested_without_naming_a_test", &[
            ("app/money.py", "def charge(n):\n    return n\n"),
            ("tests/test_money.py", "charge(1)\n"),
        ]);
        let idx = index(&caches);
        let d = def(&caches, "app/money.py", "charge");
        assert!(idx.is_covered(d));
        assert!(idx.covering(d).is_empty());
    }

    // Measurement, not an assertion: the old bare-name join against the new one over this repository.
    // Run with `cargo test coverage_delta -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn coverage_delta() {
        // the repository root: tests run in the crate's own directory now
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let files = scan::collect_files(root).unwrap();
        let caches = scan::build_caches(root, &files);

        // the old relation: callee bare name -> test-context callers, global
        let mut test_callers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for c in &caches {
            let path = path_str(&c.rel_path);
            let file_is_test = is_test_path(&path);
            for call in &c.calls {
                if file_is_test || call.test_ctx || is_test_fn_name(&call.caller) {
                    test_callers
                        .entry(call.name.clone())
                        .or_default()
                        .insert(call.caller.clone());
                }
            }
        }
        let cov = build(&caches, &[], &ContractIndex::default());

        let (mut before, mut after, mut total) = (0usize, 0usize, 0usize);
        let mut lost: Vec<(String, String, usize)> = Vec::new();
        let mut gained: Vec<(String, String)> = Vec::new();
        for (fi, c) in caches.iter().enumerate() {
            let path = path_str(&c.rel_path);
            for (ki, f) in c.funcs.iter().enumerate() {
                total += 1;
                let old = test_callers.contains_key(&f.name);
                let new = cov.is_covered((fi, ki));
                before += old as usize;
                after += new as usize;
                if old && !new {
                    lost.push((path.clone(), f.name.clone(), test_callers[&f.name].len()));
                }
                if new && !old {
                    gained.push((path.clone(), f.name.clone()));
                }
            }
        }
        println!("functions in map: {total}");
        println!("covered before (bare name): {before}");
        println!("covered after  (evidenced): {after}");
        println!("external test calls dropped: {}", cov.external_calls());
        println!("distinct tests in map: {}", cov.total_tests());
        println!("\nno longer covered: {}", lost.len());
        lost.sort_by(|a, b| b.2.cmp(&a.2));
        for (file, name, n) in lost.iter().take(20) {
            println!("  {file}::{name} (claimed {n} before)");
        }
        println!("\nnewly covered: {}", gained.len());
        for (file, name) in gained.iter().take(10) {
            println!("  {file}::{name}");
        }
        for (fi, c) in caches.iter().enumerate() {
            if path_str(&c.rel_path) != "extensions/vscode/src/log.ts" {
                continue;
            }
            for (ki, f) in c.funcs.iter().enumerate() {
                if f.name == "write" {
                    println!(
                        "\nlog.ts::write  before={} tests, after={} tests",
                        test_callers.get("write").map(|s| s.len()).unwrap_or(0),
                        cov.covering((fi, ki)).len()
                    );
                }
            }
        }
    }

    // `let f = make_fees()` says nothing about `f` until every return type is known; then it is a `Fees`,
    // and `f.total()` - inside `assert_eq!` too - covers `Fees::total` and no other `total`
    #[test]
    fn a_local_bound_to_a_call_is_typed_by_what_the_call_returns() {
        let (_dir, caches) = caches("returns", &[
            ("src/fees.rs", "pub struct Fees;\nimpl Fees {\n    pub fn total(&self) -> u32 { 3 }\n}\npub fn make_fees() -> Fees { Fees }\n"),
            ("src/other.rs", "pub struct Other;\nimpl Other {\n    pub fn total(&self) -> u32 { 4 }\n}\n"),
            ("tests/fees.rs", "use fees::make_fees;\n#[test]\nfn totals() {\n    let f = make_fees();\n    assert_eq!(f.total(), 3);\n}\n"),
        ]);
        let idx = index(&caches);
        let refs: Vec<(&str, Evidence)> = idx
            .covering(def(&caches, "src/fees.rs", "total"))
            .iter()
            .map(|r| (r.site.name.as_str(), r.evidence))
            .collect();
        assert_eq!(refs, [("totals", Evidence::ReceiverType)]);
        assert!(!idx.is_covered(def(&caches, "src/other.rs", "total")));
    }

    // go's `(value, error)`: the first name holds the value
    #[test]
    fn a_go_constructor_returning_a_tuple_types_its_first_name() {
        let (_dir, caches) = caches("go_tuple", &[
            ("billing/ledger.go", "package billing\n\ntype Ledger struct{}\n\nfunc Open() (*Ledger, error) { return &Ledger{}, nil }\n\nfunc (l *Ledger) Post(n int) {}\n"),
            ("audit/log.go", "package audit\n\ntype Log struct{}\n\nfunc (g *Log) Post(n int) {}\n"),
            ("billing/ledger_test.go", "package billing\n\nfunc TestPost(t *testing.T) {\n\tl, err := Open()\n\tl.Post(1)\n}\n"),
        ]);
        let idx = index(&caches);
        let refs: Vec<(&str, Evidence)> = idx
            .covering(def(&caches, "billing/ledger.go", "Post"))
            .iter()
            .map(|r| (r.site.name.as_str(), r.evidence))
            .collect();
        assert_eq!(refs, [("TestPost", Evidence::ReceiverType)]);
        assert!(!idx.is_covered(def(&caches, "audit/log.go", "Post")));
    }

    // An integration test names its crate, not a file: `acme_billing::charge` is whatever the crate's
    // `lib.rs` defines or re-exports as `charge`. Another crate's `charge.rs` is not it.
    #[test]
    fn a_crate_path_reaches_what_the_crate_root_exports() {
        let (_dir, caches) = caches("crates", &[
            ("crates/billing/src/lib.rs", "pub mod charge;\nmod fees;\npub use charge::charge;\n"),
            ("crates/billing/src/charge.rs", "pub fn charge(c: u64) -> u64 { c }\n"),
            (
                "crates/billing/src/fees.rs",
                "#[cfg(test)]\nmod tests {\n    #[test]\n    fn via_root() {\n        assert_eq!(crate::charge(3), 3);\n    }\n}\n",
            ),
            (
                "crates/billing/tests/api.rs",
                "use acme_billing::charge;\n#[test]\nfn charges() {\n    assert_eq!(charge(1), 1);\n}\n#[test]\nfn charges_qualified() {\n    assert_eq!(acme_billing::charge(2), 2);\n}\n",
            ),
            ("crates/ledger/src/lib.rs", "pub mod charge;\n"),
            ("crates/ledger/src/charge.rs", "pub fn charge(c: u64) -> u64 { c + 1 }\n"),
        ]);
        let projects = vec![
            ("acme-billing".to_string(), "crates/billing".to_string()),
            ("acme-ledger".to_string(), "crates/ledger".to_string()),
        ];
        let idx = build(&caches, &projects, &ContractIndex::default());
        let mut refs: Vec<&str> = idx
            .covering(def(&caches, "crates/billing/src/charge.rs", "charge"))
            .iter()
            .map(|r| r.site.name.as_str())
            .collect();
        refs.sort();
        assert_eq!(refs, ["charges", "charges_qualified", "via_root"]);
        assert!(!idx.is_covered(def(&caches, "crates/ledger/src/charge.rs", "charge")));
        // with no manifests to name the crates, the same calls stay unresolved rather than guessed at
        assert!(!index(&caches).is_covered(def(&caches, "crates/billing/src/charge.rs", "charge")));
    }

    // A test reaches what the functions it calls call, the nearest covered caller first
    #[test]
    fn reach_walks_callers_up_to_the_nearest_tested_one() {
        let (_dir, caches) = caches("reach", &[(
            "src/pay.rs",
            "pub fn charge() -> u32 { fee() }\nfn fee() -> u32 { rate() }\nfn rate() -> u32 { 3 }\nfn orphan() -> u32 { rate() }\n\
             #[cfg(test)]\nmod tests {\n    #[test]\n    fn charges() {\n        assert_eq!(super::charge(), 3);\n    }\n}\n",
        )]);
        let g = crate::graph::build_graph(&caches, &ContractIndex::default());
        let cov = index(&caches);
        let reach = |name: &str, max: usize| {
            g.tests_reaching(&cov, def(&caches, "src/pay.rs", name), max).map(|r| {
                let via: Vec<&str> = r.via.iter().map(|&i| g.name(i)).collect();
                let tests: Vec<&str> = r.tests.iter().map(|t| t.site.name.as_str()).collect();
                (r.hops, via.join(","), tests.join(","))
            })
        };
        let charged = |hops: usize| Some((hops, "charge".to_string(), "charges".to_string()));
        assert_eq!(reach("charge", 8), charged(0));
        assert_eq!(reach("fee", 8), charged(1));
        // `orphan` calls it too, but nothing tests `orphan`: the walk goes on past it
        assert_eq!(reach("rate", 8), charged(2));
        assert_eq!(reach("rate", 1), None, "past the hop limit nothing is in reach");
        assert_eq!(reach("orphan", 8), None, "no test calls it or anything that calls it");
    }

    // C and C++ are one runtime family; Rust and TypeScript are not
    #[test]
    fn families_bridge_c_and_cpp_only() {
        assert_eq!(Language::C.family(), Language::Cpp.family());
        assert_eq!(Language::JavaScript.family(), Language::TypeScript.family());
        assert_ne!(Language::Rust.family(), Language::TypeScript.family());
        assert_ne!(Language::Go.family(), Language::Rust.family());
    }
}
