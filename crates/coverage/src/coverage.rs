use crate::conventions::{is_runnable_test, is_test_code, is_test_fn_name, is_test_path};
use crate::paths::{module_segments, names_project, path_str};
use crate::contracts::ContractIndex;
use crate::extract::{normalize_type, returned_by_callee, TOP_LEVEL};
use crate::languages::Language;
use crate::model::{FileCache, Func};
use crate::par;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// How many covering tests a report *shows* per definition - a helper called by hundreds of tests would
// otherwise dominate it. Display only: the index keeps every test, and selecting tests reads all of them.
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
// the ones of those naming the caller's own instance or type, whose method `self.x()` calls
const SELF_BASES: &[&str] = &["self", "Self", "this", "cls"];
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
        }
    }
}

// A test a runner can select, addressed well enough for the runner to select it and for an editor to open it:
// a function its language marks as a test or its runner collects, or the callback a BDD or catch2 registration
// names (`it("charges a fee")`). Never a helper: what a helper reaches is credited to the tests that call it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct TestSite {
    pub name: String,
    pub file: String,
    pub line: usize,
    pub language: &'static str,
    // the type it is a method of - a pytest or unittest class, a C# test class - which a runner wants in the
    // test's id. `None` for a free function and a registered callback.
    pub owner: Option<String>,
}

// One test, and how it was tied to the definition it covers.
#[derive(Clone, Debug)]
pub struct TestRef {
    pub site: TestSite,
    // the weakest link between the test and the definition: one call when the test makes it, every call down
    // through the helpers when it reaches the definition through them
    pub evidence: Evidence,
    // how many times a recorded run saw the test run the definition - `None` for static evidence and uncounted records
    pub calls: Option<u64>,
    // the test helper whose call reaches the definition, when the test does not make the call itself
    pub via: Option<String>,
}

// Test code that reaches a definition without naming a test a runner can select: a test file's top level, or
// a helper no runnable test is seen calling - a fixture its framework injects by name, a suite's method that
// only its runner reaches. What runs it cannot be said from the source; where it is can.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize)]
pub struct Unattributed {
    pub file: String,
    pub line: usize,
    pub language: &'static str,
    // the helper, or `None` for the file's top level
    #[serde(skip_serializing_if = "Option::is_none")]
    pub helper: Option<String>,
}

// A definition: (index into `caches`, index into that file's `funcs`).
pub type DefId = (usize, usize);

// What one test call reaches and the evidence that tied it. `None`: the call leaves the project.
type Reached = Option<Match>;

// The definitions a call answers to. Empty: it stays inside the project but nothing answers with evidence.
// `ambiguous`: several answer and nothing says which one runs - an overload set, two same-named methods the
// receiver cannot tell apart - so each is one the call *may* reach, and none is one it does.
struct Match {
    defs: Vec<DefId>,
    evidence: Evidence,
    ambiguous: bool,
}

impl Match {
    // one definition is what the call reaches; several are what it may
    fn of(defs: Vec<DefId>, evidence: Evidence) -> Match {
        let ambiguous = defs.len() > 1;
        Match { defs, evidence, ambiguous }
    }

    fn nothing(evidence: Evidence) -> Match {
        Match { defs: Vec::new(), evidence, ambiguous: false }
    }
}

pub struct CoverageIndex {
    // the runnable tests that reach each definition, strongest evidence first - every one of them: callers
    // that show a few cap their own lists, and a selection that read a capped one would drop tests
    covering: BTreeMap<DefId, Vec<TestRef>>,
    // tests whose call names the definition among several that answer to it - they may cover it, and
    // nothing in the source says whether they do
    maybe: BTreeMap<DefId, Vec<TestRef>>,
    // test code that reaches the definition but names no runnable test
    unattributed: BTreeMap<DefId, Vec<Unattributed>>,
    // for each piece of test code - a helper, or a test another test calls - the runnable tests that reach
    // it, and those that may: a change to a helper is a change to every test that calls it
    through: BTreeMap<DefId, Vec<TestRef>>,
    maybe_through: BTreeMap<DefId, Vec<TestRef>>,
    // the file-level test code that reaches each piece of test code, which names no test either
    through_files: BTreeMap<DefId, Vec<Unattributed>>,
    // every runnable test in the map, whether or not its calls resolved: the denominator for "just run
    // everything". A helper is not one.
    total_tests: usize,
    // test calls dropped as leaving the project, reported so the gating is
    // auditable rather than silent
    external_calls: usize,
    // test calls that stay inside the project but that nothing answers to with evidence: a test may reach
    // more than the index says, and this is how much more it could
    unresolved_calls: usize,
    // fixtures a recorded run saw execute each definition - kept apart from `covering` so the call-graph walk stays static
    observed: BTreeMap<DefId, Vec<TestRef>>,
    // definitions that are test code. A test is the coverage, never something
    // covered, so neither the source nor a recorded run ties a test to one.
    test_code: BTreeSet<DefId>,
    // the test code a runner selects, each as the test it is
    runnable: BTreeMap<DefId, TestSite>,
}

impl CoverageIndex {
    // The runnable tests the source shows reaching one definition, strongest evidence first, uncapped.
    pub fn covering(&self, def: DefId) -> &[TestRef] {
        self.covering.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // every test tied to a definition - the fixtures a run saw execute it, then the tests the source shows.
    // Uncapped: a report showing it caps its own copy at `MAX_TESTED_BY`.
    pub fn tested_by(&self, def: DefId) -> Vec<TestRef> {
        let seen = self.observed.get(&def).map(|v| &v[..]).unwrap_or_default();
        let mut refs = seen.to_vec();
        refs.extend(self.covering(def).iter().filter(|r| !seen.iter().any(|s| s.site == r.site)).cloned());
        refs
    }

    // Does a test a runner can select - or a fixture a recorded run saw - reach this definition? Test code
    // that names no test does not count: see `unattributed`.
    pub fn is_covered(&self, def: DefId) -> bool {
        self.covering.contains_key(&def) || self.observed.contains_key(&def)
    }

    // the tests that may reach a definition: their call answers to it and to others alike
    pub fn maybe(&self, def: DefId) -> &[TestRef] {
        self.maybe.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // the test code that reaches a definition without naming a test
    pub fn unattributed(&self, def: DefId) -> &[Unattributed] {
        self.unattributed.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // For test code: the runnable tests that call it, directly or through other helpers - what a change to
    // it has to rerun. A runnable test is not listed as reaching itself.
    pub fn tests_through(&self, def: DefId) -> &[TestRef] {
        self.through.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // for test code: the tests whose call may reach it, among others that answer to the same name
    pub fn maybe_through(&self, def: DefId) -> &[TestRef] {
        self.maybe_through.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // for test code: the file-level test code that calls it
    pub fn files_through(&self, def: DefId) -> &[Unattributed] {
        self.through_files.get(&def).map(|v| &v[..]).unwrap_or_default()
    }

    // a recorded run's fixtures, each one the strongest evidence there is - it ran the definition
    pub fn observe(&mut self, observed: &crate::observed::Observed) {
        for (&def, fixtures) in &observed.ran {
            if self.test_code.contains(&def) {
                continue;
            }
            let mut refs: Vec<TestRef> = fixtures
                .iter()
                .map(|&f| TestRef {
                    site: observed.fixtures[f].site(),
                    evidence: Evidence::Observed,
                    calls: observed.calls(def, f),
                    via: None,
                })
                .collect();
            refs.sort_by(|x, y| (&x.site.file, &x.site.name).cmp(&(&y.site.file, &y.site.name)));
            self.observed.insert(def, refs);
        }
    }

    // The test a definition is, when a runner selects it - `None` for a helper and for code that is no test
    pub fn runnable(&self, def: DefId) -> Option<&TestSite> {
        self.runnable.get(&def)
    }

    pub fn total_tests(&self) -> usize {
        self.total_tests
    }

    pub fn external_calls(&self) -> usize {
        self.external_calls
    }

    pub fn unresolved_calls(&self) -> usize {
        self.unresolved_calls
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
        caches,
    };
    // every file's test calls resolved at once, each with the definition making it - folding them in below
    // is order-free, sets and counts
    let resolved: Vec<Vec<(usize, Option<usize>, Reached)>> = par::map(caches.len(), |a| {
        let c = &caches[a];
        let file_is_test = is_test_path(&path_str(&c.rel_path));
        let defined = defined_in(c);
        c.calls
            .iter()
            .enumerate()
            .filter(|(_, call)| file_is_test || call.test_ctx || is_test_fn_name(&call.caller))
            .map(|(ci, call)| {
                let caller = enclosing(c, &defined, &call.caller, call.line);
                // An rpc is the one call that crosses runtime families on
                // purpose: a python test through the stub exercises the go
                // handler behind it. Settled before `resolve`, whose family
                // rule would refuse it. The stub reaches the rpc and every
                // handler of it, which is what the schema says it does.
                let rpc = contracts.caller(a, ci).map(|link| Match {
                    defs: contracts.targets(link.contract),
                    evidence: Evidence::Rpc,
                    ambiguous: false,
                });
                let matched = rpc.or_else(|| resolve(
                    Site {
                        file: a,
                        name: call.name.as_str(),
                        qualifier: call.qualifier.as_deref(),
                        recv_type: call.recv_type.as_deref().and_then(|r| reach.receiver(a, r)),
                        package_scoped: c.language.package_scoped(),
                        implicit_members: c.language.implicit_member_scope(),
                        caller_owner: caller.and_then(|k| c.funcs[k].owner.as_deref()),
                    },
                    &tables,
                ));
                (ci, caller, matched)
            })
            .collect()
    });

    let test_code = test_defs(caches);
    // every runnable test function, called into or not
    let mut runnable: BTreeMap<DefId, TestSite> = BTreeMap::new();
    for (fi, c) in caches.iter().enumerate() {
        let path = path_str(&c.rel_path);
        for (ki, f) in c.funcs.iter().enumerate() {
            if is_runnable_test(c.language, &path, f) {
                runnable.insert((fi, ki), func_site(c, &path, f));
            }
        }
    }
    let mut tests: BTreeSet<TestSite> = runnable.values().cloned().collect();

    // every test call that answered to something, by who made it
    let mut calls: Vec<(Caller, Match)> = Vec::new();
    let mut external_calls = 0usize;
    let mut unresolved_calls = 0usize;
    for ((a, c), found) in caches.iter().enumerate().zip(resolved) {
        if found.is_empty() {
            continue;
        }
        let path = path_str(&c.rel_path);
        // A registered callback (`it("charges")`, a catch2 `TEST_CASE`) is no definition: it is the test its
        // title names, at the line registering it, and all its calls credit that one test. A caller the
        // extractor recorded no registration for is placed at its first call.
        let mut first_call: BTreeMap<&str, usize> = BTreeMap::new();
        for (ci, caller, _) in &found {
            let call = &c.calls[*ci];
            if caller.is_none() && call.caller != TOP_LEVEL {
                let line = first_call.entry(call.caller.as_str()).or_insert(call.line);
                *line = (*line).min(call.line);
            }
        }
        for (ci, caller, matched) in found {
            let call = &c.calls[ci];
            let caller = match caller {
                _ if call.caller == TOP_LEVEL => Caller::File(Unattributed {
                    file: path.clone(),
                    line: call.line,
                    language: c.language.as_str(),
                    helper: None,
                }),
                Some(ki) => match runnable.get(&(a, ki)) {
                    Some(site) => Caller::Test(site.clone()),
                    None => Caller::Helper((a, ki)),
                },
                None => {
                    let first = first_call.get(call.caller.as_str()).copied().unwrap_or(call.line);
                    let site = label_site(c, &path, &call.caller, first);
                    tests.insert(site.clone());
                    Caller::Test(site)
                }
            };
            match matched {
                None => external_calls += 1,
                Some(m) if m.defs.is_empty() => unresolved_calls += 1,
                Some(m) => calls.push((caller, m)),
            }
        }
    }

    // What reaches each piece of test code: the runnable tests calling it and the file-level code calling it,
    // then on down through every helper it calls in turn, until a round learns nothing more.
    let mut reached: BTreeMap<DefId, BTreeMap<TestSite, Tie>> = BTreeMap::new();
    let mut from_files: BTreeMap<DefId, BTreeSet<Unattributed>> = BTreeMap::new();
    let mut helper_calls: Vec<(DefId, DefId, Evidence, bool)> = Vec::new();
    for (caller, m) in &calls {
        for &d in m.defs.iter().filter(|d| test_code.contains(d)) {
            match caller {
                // a test that calls itself reaches nothing new
                Caller::Test(site) if runnable.get(&d) != Some(site) => {
                    tie(reached.entry(d).or_default(), site, Tie::new(m.evidence, m.ambiguous));
                }
                Caller::Test(_) => {}
                Caller::Helper(h) => helper_calls.push((*h, d, m.evidence, m.ambiguous)),
                Caller::File(at) => {
                    from_files.entry(d).or_default().insert(at.clone());
                }
            }
        }
    }
    loop {
        let mut grew = false;
        for &(h, d, evidence, ambiguous) in &helper_calls {
            if h == d {
                continue;
            }
            let tests: Vec<(TestSite, Tie)> =
                reached.get(&h).into_iter().flatten().map(|(s, t)| (s.clone(), t.then(evidence, ambiguous))).collect();
            for (site, t) in tests {
                if runnable.get(&d) != Some(&site) {
                    grew |= tie(reached.entry(d).or_default(), &site, t);
                }
            }
            let files: Vec<Unattributed> = from_files.get(&h).into_iter().flatten().cloned().collect();
            for at in files {
                grew |= from_files.entry(d).or_default().insert(at);
            }
        }
        if !grew {
            break;
        }
    }

    // What the tests reach outside test code: by their own calls, and through every helper they reach. A
    // helper no runnable test is seen calling still runs what it calls - under no test anyone can name.
    let mut hits: BTreeMap<DefId, BTreeMap<TestSite, Tie>> = BTreeMap::new();
    let mut unattributed: BTreeMap<DefId, BTreeSet<Unattributed>> = BTreeMap::new();
    for (caller, m) in &calls {
        let code: Vec<DefId> = m.defs.iter().copied().filter(|d| !test_code.contains(d)).collect();
        if code.is_empty() {
            continue;
        }
        match caller {
            Caller::Test(site) => {
                for &d in &code {
                    tie(hits.entry(d).or_default(), site, Tie::new(m.evidence, m.ambiguous));
                }
            }
            Caller::Helper(h) => {
                let tests = reached.get(h);
                let named = tests.is_some_and(|t| !t.is_empty());
                let files = from_files.get(h);
                for &d in &code {
                    for (site, t) in tests.into_iter().flatten() {
                        let t = Tie { via: Some(caches[h.0].funcs[h.1].name.clone()), ..t.then(m.evidence, m.ambiguous) };
                        tie(hits.entry(d).or_default(), site, t);
                    }
                    if !named {
                        unattributed.entry(d).or_default().insert(helper_site(caches, *h));
                    }
                    unattributed.entry(d).or_default().extend(files.into_iter().flatten().cloned());
                }
            }
            Caller::File(at) => {
                for &d in &code {
                    unattributed.entry(d).or_default().insert(at.clone());
                }
            }
        }
    }

    let (covering, maybe) = split(hits);
    let (through, maybe_through) = split(reached);
    CoverageIndex {
        covering,
        maybe,
        unattributed: one_per_place(unattributed),
        through,
        maybe_through,
        through_files: one_per_place(from_files),
        total_tests: tests.len(),
        external_calls,
        unresolved_calls,
        observed: BTreeMap::new(),
        test_code,
        runnable,
    }
}

// who makes a test call
enum Caller {
    // a test a runner can select
    Test(TestSite),
    // test code that is not one: a helper, a fixture, a suite's method
    Helper(DefId),
    // a test file's top level
    File(Unattributed),
}

// How a test is tied to what it reaches: the weakest evidence on the way, whether any call on the way answered
// to more than one definition, and the helper making the last call.
#[derive(Clone)]
struct Tie {
    evidence: Evidence,
    ambiguous: bool,
    via: Option<String>,
}

impl Tie {
    fn new(evidence: Evidence, ambiguous: bool) -> Tie {
        Tie { evidence, ambiguous, via: None }
    }

    // the same test, one call further down
    fn then(&self, evidence: Evidence, ambiguous: bool) -> Tie {
        Tie { evidence: self.evidence.max(evidence), ambiguous: self.ambiguous || ambiguous, via: self.via.clone() }
    }

    // a definite tie beats an ambiguous one, then the stronger evidence, then the test's own call
    fn rank(&self) -> (bool, Evidence, bool) {
        (self.ambiguous, self.evidence, self.via.is_some())
    }
}

// keep the better of two ties between one test and one definition - true when it changed
fn tie(slot: &mut BTreeMap<TestSite, Tie>, site: &TestSite, t: Tie) -> bool {
    match slot.get_mut(site) {
        Some(have) if have.rank() <= t.rank() => false,
        Some(have) => {
            *have = t;
            true
        }
        None => {
            slot.insert(site.clone(), t);
            true
        }
    }
}

// the tests that do reach each definition, and those that may, strongest evidence first
type Split = (BTreeMap<DefId, Vec<TestRef>>, BTreeMap<DefId, Vec<TestRef>>);
fn split(ties: BTreeMap<DefId, BTreeMap<TestSite, Tie>>) -> Split {
    let (mut does, mut may): Split = (BTreeMap::new(), BTreeMap::new());
    for (def, sites) in ties {
        for (site, t) in sites {
            let r = TestRef { site, evidence: t.evidence, calls: None, via: t.via };
            let into = if t.ambiguous { &mut may } else { &mut does };
            into.entry(def).or_default().push(r);
        }
    }
    for refs in does.values_mut().chain(may.values_mut()) {
        refs.sort_by(|x, y| (x.evidence, &x.site.file, &x.site.name).cmp(&(y.evidence, &y.site.file, &y.site.name)));
    }
    (does, may)
}

// each file's top level and each helper once, at its first line
fn one_per_place(found: BTreeMap<DefId, BTreeSet<Unattributed>>) -> BTreeMap<DefId, Vec<Unattributed>> {
    found
        .into_iter()
        .filter_map(|(def, places)| {
            let mut seen: BTreeSet<(String, Option<String>)> = BTreeSet::new();
            let kept: Vec<Unattributed> =
                places.into_iter().filter(|u| seen.insert((u.file.clone(), u.helper.clone()))).collect();
            (!kept.is_empty()).then_some((def, kept))
        })
        .collect()
}

// a runnable test function, as a runner would select it
fn func_site(c: &FileCache, path: &str, f: &Func) -> TestSite {
    TestSite {
        name: f.name.clone(),
        file: path.to_string(),
        line: f.line,
        language: c.language.as_str(),
        owner: f.owner.clone(),
    }
}

// The test a registered title is, at the first line registering it in the file - or at `fallback` where the
// extractor recorded no registration. `coverage` and the trigger list both name a label test through this.
pub fn label_site(c: &FileCache, path: &str, name: &str, fallback: usize) -> TestSite {
    let line = c.labels.iter().filter(|l| l.name == name).map(|l| l.start_line).min().unwrap_or(fallback);
    TestSite { name: name.to_string(), file: path.to_string(), line, language: c.language.as_str(), owner: None }
}

// a helper no runnable test is seen calling, as the place its reach is reported from
fn helper_site(caches: &[FileCache], (fi, ki): DefId) -> Unattributed {
    let c = &caches[fi];
    let f = &c.funcs[ki];
    Unattributed {
        file: path_str(&c.rel_path),
        line: f.line,
        language: c.language.as_str(),
        helper: Some(f.name.clone()),
    }
}

// each name a file defines, with every definition of it
fn defined_in(c: &FileCache) -> BTreeMap<&str, Vec<usize>> {
    let mut out: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (ki, f) in c.funcs.iter().enumerate() {
        out.entry(f.name.as_str()).or_default().push(ki);
    }
    out
}

// The definition a call's `caller` names: the one of that name whose body holds the call, the innermost when
// one nests in another. `None` for a file's top level and for a registered callback, which no definition is.
fn enclosing(c: &FileCache, defined: &BTreeMap<&str, Vec<usize>>, name: &str, line: usize) -> Option<usize> {
    defined
        .get(name)?
        .iter()
        .copied()
        .filter(|&k| c.funcs[k].start_line <= line && line <= c.funcs[k].end_line)
        .min_by_key(|&k| c.funcs[k].end_line.saturating_sub(c.funcs[k].start_line))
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
    package_scoped: bool,
    // a class's own methods are in scope unqualified - C++, C#, Zig
    implicit_members: bool,
    // the type the calling function is a method of, which `self.x()` names
    caller_owner: Option<&'a str>,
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
    caches: &'a [FileCache],
}

// The definitions one test call answers to, and the evidence that tied them - see `Match`. `None`: the call
// leaves the project (counted, not ignored). Nothing here falls back to a bare name: a call that no evidence
// ties to a definition stays unresolved, whatever its name happens to match.
fn resolve(site: Site, t: &Tables) -> Option<Match> {
    let family = t.families[site.file];
    let owner = |&(b, k): &DefId| t.caches[b].funcs[k].owner.as_deref();
    // A bare call reaches a free function: a method takes a receiver, except where a class's own methods are
    // in scope unqualified. `self.x()` and its kin name a method of the caller's own type.
    let bare = site.qualifier.is_none() && !site.implicit_members;
    let fitting = |defs: &[DefId]| -> Vec<DefId> {
        defs.iter().copied().filter(|d| t.families[d.0] == family && !(bare && owner(d).is_some())).collect()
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
            let hits: Vec<DefId> = defs.iter().copied().filter(|&(b, _)| t.families[b] == family).collect();
            if !hits.is_empty() {
                return Some(Match::of(hits, Evidence::ReceiverType));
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

    let candidates = t.by_name.get(site.name).map(|v| fitting(v)).unwrap_or_default();
    if candidates.is_empty() {
        return Some(Match::nothing(Evidence::SameFile));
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
        // an unqualified call next to the definition it names - `self.x()` the caller's own type's, when
        // the file defines that name on more than one type
        if let Some(defs) = t.by_file_name.get(&(site.file, site.name)) {
            let mut hits = fitting(defs);
            let own = site.qualifier.is_some_and(|q| module_segments(q).all(|s| SELF_BASES.contains(&s)));
            if own && site.caller_owner.is_some() {
                narrow(&mut hits, |d| owner(d) == site.caller_owner);
            }
            if !hits.is_empty() {
                return Some(Match::of(hits, Evidence::SameFile));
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
                return Some(Match::of(hits, Evidence::SamePackage));
            }
        }
        // the name was imported from a file that defines it - from more than one, and the call may be either
        let hits: Vec<DefId> = candidates
            .iter()
            .copied()
            .filter(|&(b, _)| {
                t.imported[site.file]
                    .get(site.name)
                    .is_some_and(|s| s.contains(&b))
            })
            .collect();
        if !hits.is_empty() {
            return Some(Match::of(hits, Evidence::Import));
        }
        // `crate::parse()`: nothing is left of the qualifier once `crate` is stripped, but it still says where
        if let Some(one) = krate.and_then(through_root) {
            return Some(Match::of(vec![one], Evidence::Qualifier));
        }
        return Some(Match::nothing(Evidence::Import));
    }

    // A qualifier segment naming the file the definition lives in, and - where that file holds several - the
    // type it is a method of (`Fees::new`, `Ledger.open`). A path that names a crate settles which file;
    // what still answers in more than one place is a call that may reach any of them.
    let mut hits: Vec<DefId> = candidates
        .iter()
        .copied()
        .filter(|&(b, _)| segs.iter().any(|s| t.aliases[b].contains(*s)))
        .collect();
    if let Some(k) = krate {
        narrow(&mut hits, |&(b, _)| t.reach.crates.holds(k, b));
    }
    narrow(&mut hits, |d| owner(d).is_some_and(|o| segs.contains(&o)));
    if let Some(one) = krate.and_then(through_root).filter(|one| hits.len() > 1 && hits.contains(one)) {
        return Some(Match::of(vec![one], Evidence::Qualifier));
    }
    if !hits.is_empty() {
        return Some(Match::of(hits, Evidence::Qualifier));
    }
    if let Some(one) = krate.and_then(through_root) {
        return Some(Match::of(vec![one], Evidence::Qualifier));
    }
    Some(Match::nothing(Evidence::Qualifier))
}

#[cfg(test)]
mod tests;
