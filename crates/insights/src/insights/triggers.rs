use super::commands::commands;
use super::targets::target_id;
use super::Graph;
use crate::changes::{self, ChangedFunction, Coverage};
use crate::coverage::{self, CoverageIndex, DefId, Evidence, TestRef, TestSite, Unattributed};
use crate::graph::MAX_HOPS;
use crate::model::FileCache;
use crate::observed::{Observed, Selection};
use crate::paths::path_str;
use ccc_lang::languages::Language;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// how many changed or impacted functions one row names as its reason
const MAX_COVERS: usize = 8;

const NOTE: &str = "A test is in `run` only where evidence ties it to the change: a call it makes - itself or \
    through test helpers - resolves to a changed function or to a caller of one, a recorded run saw it execute \
    one, or the test itself changed. Nothing is matched by name alone. `uncertain` lists tests whose call may \
    reach the change or another definition, `unattributed` test code that reaches it but names no test, and \
    `unmapped` the changes the call graph does not follow. While any of those is non-empty `complete` is false, \
    and only the full suite is sure to cover the change.";

// a test as the trigger list tells tests apart: its file, the class it is in, its name
type Key = (String, Option<String>, String);

fn key(s: &TestSite) -> Key {
    (s.file.clone(), s.owner.clone(), s.name.clone())
}

struct Run {
    site: TestSite,
    // calls up from a changed function to the one the test reaches - 0 when it reaches a changed one, or is one
    distance: usize,
    // what it reaches, by calls up from the change: the changed functions at 0, their callers above
    covers: BTreeMap<usize, BTreeSet<String>>,
    // the strongest tie behind it - `observed` when a recorded run saw it; `None` when only its own edit did
    evidence: Option<Evidence>,
    // the test itself changed
    changed: bool,
    // the changed test code it calls
    helpers: BTreeSet<String>,
}

impl Run {
    fn reason(&self) -> String {
        let names = |s: &BTreeSet<String>| s.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let mut why: Vec<String> = Vec::new();
        if self.changed {
            why.push("it changed".to_string());
        }
        if !self.helpers.is_empty() {
            why.push(format!("it calls {}, which changed", names(&self.helpers)));
        }
        if let Some((&d, reached)) = self.covers.iter().next() {
            why.push(match (d, self.evidence) {
                (0, Some(Evidence::Observed)) => format!("a recorded run saw it run {}, which changed", names(reached)),
                (0, _) => format!("it references {}, which changed", names(reached)),
                (d, _) => format!("it reaches the change through {d} call hop(s) via {}", names(reached)),
            });
        }
        why.join("; ")
    }

    fn json(&self) -> Value {
        let covers: BTreeSet<&String> = self.covers.values().flatten().collect();
        let mut v = json!({
            "test": self.site.name,
            "file": self.site.file,
            "line": self.site.line,
            "language": self.site.language,
            "distance": self.distance,
            // why this test is in the list
            "covers": covers,
            "evidence": self.evidence.map(Evidence::label),
            "changed": self.changed,
            "reason": self.reason(),
        });
        if let Some(owner) = &self.site.owner {
            v["owner"] = json!(owner);
        }
        if !self.helpers.is_empty() {
            v["helpers"] = json!(self.helpers);
        }
        v
    }
}

// a test whose call may reach the change, and may reach another definition instead
struct Maybe {
    site: TestSite,
    // the functions that call may reach: changed ones, or callers of them
    covers: BTreeSet<String>,
}

// what the walk finds, each test and place once
#[derive(Default)]
struct Lists {
    run: BTreeMap<Key, Run>,
    maybe: BTreeMap<Key, Maybe>,
    unattributed: BTreeMap<Unattributed, BTreeSet<String>>,
}

impl Lists {
    fn run(&mut self, site: &TestSite, distance: usize) -> &mut Run {
        let run = self.run.entry(key(site)).or_insert_with(|| Run {
            site: site.clone(),
            distance,
            covers: BTreeMap::new(),
            evidence: None,
            changed: false,
            helpers: BTreeSet::new(),
        });
        run.distance = run.distance.min(distance);
        run
    }

    // the test `r` names reaches `name`, `distance` calls up from a change
    fn reaches(&mut self, r: &TestRef, distance: usize, name: &str) {
        let run = self.run(&r.site, distance);
        run.evidence = Some(run.evidence.map_or(r.evidence, |e| e.min(r.evidence)));
        if run.covers.values().map(BTreeSet::len).sum::<usize>() < MAX_COVERS {
            run.covers.entry(distance).or_default().insert(name.to_string());
        }
    }

    // the test `r` names runs `helper`, test code that changed
    fn through(&mut self, r: &TestRef, helper: &str) {
        let run = self.run(&r.site, 0);
        run.evidence = Some(run.evidence.map_or(r.evidence, |e| e.min(r.evidence)));
        if run.helpers.len() < MAX_COVERS {
            run.helpers.insert(helper.to_string());
        }
    }

    fn maybe(&mut self, site: &TestSite, name: &str) {
        let m = self.maybe.entry(key(site)).or_insert_with(|| Maybe { site: site.clone(), covers: BTreeSet::new() });
        if m.covers.len() < MAX_COVERS {
            m.covers.insert(name.to_string());
        }
    }

    fn unattributed(&mut self, at: &Unattributed, name: &str) {
        let covers = self.unattributed.entry(at.clone()).or_default();
        if covers.len() < MAX_COVERS {
            covers.insert(name.to_string());
        }
    }
}

// The trigger walk, run before the recommendations so its gap list can pin the
// `test_targets` rows those gaps cite. Splitting it out is what keeps the two
// sections consistent: one walk decides both what runs and what is missing.
pub(super) struct Triggered {
    run: Vec<Run>,
    // tests whose call may reach the change - none of them in `run`
    uncertain: Vec<Maybe>,
    // test code that reaches the change naming no test, with what it reaches
    unattributed: Vec<(Unattributed, BTreeSet<String>)>,
    // changes the call graph does not follow
    unmapped: Vec<Value>,
    // changed functions no test reaches at all, in report order
    pub(super) gaps: Vec<(String, String, Vec<usize>)>,
    // every test a runner selects in the map, for the "just run everything" call
    total_tests: usize,
    any_change: bool,
}

pub(super) fn triggered(g: &Graph, cov: &CoverageIndex, report: &changes::ChangesReport) -> Triggered {
    let caches = g.caches;
    let by_path: BTreeMap<String, usize> =
        caches.iter().enumerate().map(|(i, c)| (path_str(&c.rel_path), i)).collect();
    let mut lists = Lists::default();

    // Exactly the definitions that changed - a name would take in every overload and same-named method too.
    // Test code is run, never traced: what calls a test is other tests.
    let mut seeds: Vec<usize> = Vec::new();
    for c in &report.changed_functions {
        if c.coverage == Coverage::Test {
            changed_test_code(cov, caches, c, &mut lists);
        } else {
            seeds.extend(g.position(c.def));
        }
    }

    // Up the calls known to reach their target, as far as the change report's own labels look: every test
    // tied to what is reached runs, by the same evidence the report labels coverage with.
    let sure = g.callers_within(&seeds, MAX_HOPS, false);
    for (n, d) in by_distance(&sure) {
        let (def, name) = (g.node_def(n), g.name(n));
        for r in cov.tested_by(def) {
            lists.reaches(&r, d, name);
        }
        for r in cov.maybe(def) {
            lists.maybe(&r.site, name);
        }
        for at in cov.unattributed(def) {
            lists.unattributed(at, name);
        }
    }
    // And up the calls that may reach theirs or another definition: what may run the change, never what does.
    let all = g.callers_within(&seeds, MAX_HOPS, true);
    for (n, _) in by_distance(&all).into_iter().filter(|(n, _)| !sure.contains_key(n)) {
        let (def, name) = (g.node_def(n), g.name(n));
        for r in cov.tested_by(def).iter().chain(cov.maybe(def)) {
            lists.maybe(&r.site, name);
        }
        for at in cov.unattributed(def) {
            lists.unattributed(at, name);
        }
    }

    let mut unmapped: Vec<Value> = Vec::new();
    // An edit in no definition: inside a registered test (`it("..", () => {..})`, a catch2 `TEST_CASE`) it is
    // an edit to that test, which reruns. Anywhere else - imports, module-level statements, lines the base
    // numbered - nothing says which tests it touches.
    for m in &report.module_code {
        let file = by_path.get(&m.file).filter(|_| !m.removed).map(|&fi| &caches[fi]);
        let mut traced = file.is_some();
        let mut edited: BTreeSet<(&str, usize)> = BTreeSet::new();
        if let Some(c) = file {
            for line in m.lines[0]..=m.lines[1] {
                let inner = c
                    .labels
                    .iter()
                    .filter(|l| l.start_line <= line && line <= l.end_line)
                    .min_by_key(|l| l.end_line - l.start_line);
                match inner {
                    Some(l) => {
                        edited.insert((l.name.as_str(), l.start_line));
                    }
                    None => traced = false,
                }
            }
            for &(name, line) in &edited {
                lists.run(&coverage::label_site(c, &m.file, name, line), 0).changed = true;
            }
        }
        if !traced {
            unmapped.push(json!({"kind": "module_code", "file": m.file, "lines": m.lines, "removed": m.removed}));
        }
    }
    // types and constants: what reads them is not followed
    for d in &report.changed_definitions {
        unmapped.push(json!({
            "kind": "definition", "file": d.file, "name": d.name, "definition": d.kind,
            "lines": d.lines, "removed": d.removed,
        }));
    }
    // a function taken out: what still called it is nowhere in the head to walk from
    for d in report.deleted_functions.iter().filter(|d| !d.test) {
        unmapped.push(json!({
            "kind": "deleted_function", "file": d.file, "name": d.function, "owner": d.owner, "lines": d.lines,
        }));
    }
    // a file the map does not hold - configuration, data, a language ccc does not read, one `ccc:skip`
    // withdrew. A deleted source file is its deleted functions and definitions, listed above.
    for f in &report.changed_files {
        let source_gone = f.status == "deleted" && Language::from_path(Path::new(&f.path)).is_some();
        if !by_path.contains_key(&f.path) && !source_gone {
            unmapped.push(json!({"kind": "file", "file": f.path, "status": f.status}));
        }
    }

    let ran: BTreeSet<Key> = lists.run.keys().cloned().collect();
    let mut run: Vec<Run> = lists.run.into_values().collect();
    run.sort_by(|a, b| {
        (a.distance, &a.site.file, &a.site.owner, &a.site.name).cmp(&(b.distance, &b.site.file, &b.site.owner, &b.site.name))
    });
    let uncertain: Vec<Maybe> = lists.maybe.into_iter().filter(|(k, _)| !ran.contains(k)).map(|(_, m)| m).collect();

    // Changed functions no test reaches: the gaps a pipeline should fail on. The change set labelled each
    // one off this same graph, so the gaps are exactly its `untested` - a changed *test* is labelled a test,
    // never a gap, since `test_targets` never ranks one and the advice could not be acted on.
    let gaps: Vec<(String, String, Vec<usize>)> = report
        .changed_functions
        .iter()
        .filter(|c| c.coverage == Coverage::Untested)
        .map(|c| (c.file.clone(), c.function.clone(), c.lines.to_vec()))
        .collect();

    Triggered {
        run,
        uncertain,
        unattributed: lists.unattributed.into_iter().collect(),
        unmapped,
        gaps,
        // every test a runner selects, not only the ones whose calls resolved: this is the denominator for
        // "just run everything", so gating what counts as coverage must not quietly shrink the suite
        total_tests: cov.total_tests(),
        any_change: !report.changed_files.is_empty(),
    }
}

// A changed test reruns itself; changed test code reruns the tests that call it. The tests that only may call
// it, and the file-level code that does, are said as such - test code nothing is seen calling, is named.
fn changed_test_code(cov: &CoverageIndex, caches: &[FileCache], c: &ChangedFunction, lists: &mut Lists) {
    let runnable = cov.runnable(c.def);
    if let Some(site) = runnable {
        lists.run(site, 0).changed = true;
    }
    let (through, maybe, files) = (cov.tests_through(c.def), cov.maybe_through(c.def), cov.files_through(c.def));
    for r in through {
        lists.through(r, &c.function);
    }
    for r in maybe {
        lists.maybe(&r.site, &c.function);
    }
    for at in files {
        lists.unattributed(at, &c.function);
    }
    if runnable.is_none() && through.is_empty() && maybe.is_empty() && files.is_empty() {
        let (fi, ki) = c.def;
        let at = Unattributed {
            file: c.file.clone(),
            line: caches[fi].funcs[ki].line,
            language: caches[fi].language.as_str(),
            helper: Some(c.function.clone()),
        };
        lists.unattributed(&at, &c.function);
    }
}

// a walk's nodes, nearest first
fn by_distance(walk: &BTreeMap<usize, usize>) -> Vec<(usize, usize)> {
    let mut nodes: Vec<(usize, usize)> = walk.iter().map(|(&n, &d)| (n, d)).collect();
    nodes.sort_by_key(|&(n, d)| (d, n));
    nodes
}

// Which tests a change makes necessary, ranked by call-hop `distance`, and what of the change no test is tied
// to. The change set itself is not restated; it lives under `changes`.
pub(super) fn test_triggers(
    root: &Path,
    caches: &[FileCache],
    report: &changes::ChangesReport,
    trig: &Triggered,
    targets: &Value,
) -> Value {
    let Triggered { run, uncertain, unattributed, unmapped, gaps, total_tests, any_change } = trig;
    let empty = Vec::new();
    let known: BTreeSet<&str> = targets["targets"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    // A gap is a *reference* into `test_targets`, not a second copy of the
    // recommendation. Those rows are pinned against truncation, so `resolved`
    // is only false for a function `test_targets` never ranks at all - a test
    // function, which is never the target of one.
    let add: Vec<Value> = gaps
        .iter()
        .map(|(file, function, lines)| {
            let id = target_id(file, function);
            json!({
                "target": id,
                "resolved": known.contains(id.as_str()),
                "lines": lines,
            })
        })
        .collect();

    let sites: Vec<&TestSite> = run.iter().map(|r| &r.site).collect();
    let commands = commands(root, caches, &sites);

    let dirty: Vec<&str> = report
        .changed_files
        .iter()
        .filter(|f| f.uncommitted)
        .map(|f| f.path.as_str())
        .collect();

    // When the trigger set covers most of the suite, a long name filter is
    // slower and more fragile than just running everything - say so rather
    // than emitting a 60-name command.
    let total_tests = *total_tests;
    let full_suite = total_tests > 0 && run.len() * 5 >= total_tests * 4;

    json!({
        "available": true,
        "base": report.base,
        "base_sha": report.base_sha,
        "head_sha": report.head_sha,
        // uncommitted edits are included in the diff, and named here
        "uncommitted_files": dirty,
        // The change set is under the payload's `changes` key - `services_to_test`
        // is repeated because it is three words and the header renders it.
        "services_to_test": report.services_to_test,
        "change_set": "changes",
        "run": run.iter().map(Run::json).collect::<Vec<_>>(),
        // tests whose call may reach the change and may reach another definition instead - none is in `run`
        "uncertain": uncertain.iter().map(|m| {
            let mut v = json!({
                "test": m.site.name,
                "file": m.site.file,
                "line": m.site.line,
                "language": m.site.language,
                "covers": m.covers,
                "reason": format!(
                    "its call may reach {} or another definition answering to the same name",
                    m.covers.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
                ),
            });
            if let Some(owner) = &m.site.owner {
                v["owner"] = json!(owner);
            }
            v
        }).collect::<Vec<_>>(),
        // test code that reaches the change but names no test a runner selects: a file's top level, a helper
        // no test is seen calling
        "unattributed": unattributed.iter().map(|(at, covers)| {
            let mut v = json!({"file": at.file, "line": at.line, "language": at.language, "covers": covers});
            if let Some(helper) = &at.helper {
                v["helper"] = json!(helper);
            }
            v
        }).collect::<Vec<_>>(),
        // what changed that the call graph does not follow, so no test is tied to it
        "unmapped": unmapped,
        // running `run` is known to cover every change: with `false`, a test may reach the change that `run`
        // leaves out, or something changed that nothing traces - only the full suite is sure
        "complete": unmapped.is_empty() && uncertain.is_empty() && unattributed.is_empty(),
        "add": add,
        "commands": commands,
        "total_tests": total_tests,
        // the selection has stopped being a saving
        "full_suite_advised": full_suite,
        "counts": {
            "changed_files": report.changed_files.len(),
            "changed_functions": report.changed_functions.len(),
            "uncommitted_files": dirty.len(),
            "tests_to_run": run.len(),
            "gaps": add.len(),
            "direct": run.iter().filter(|r| r.distance == 0).count(),
            "uncertain": uncertain.len(),
            "unattributed": unattributed.len(),
            "unmapped": unmapped.len(),
        },
        "note": NOTE,
        "changed_note": if *any_change {
            format!("changes are diffed against the merge-base with {}, uncommitted edits included", report.base)
        } else {
            format!("no change against {}: the branch and its working tree match it", report.base)
        },
    })
}

// What a recorded run saw - the fixtures that executed the change, as the safe set and the cheapest cover.
// The safe set is in `run` already, through the coverage it adds to; a test written since the recording
// exists only in the source, so the static walk still stands beside it.
pub(super) fn observed_triggers(
    root: &Path,
    report: &changes::ChangesReport,
    caches: &[FileCache],
    observed: &Observed,
) -> Value {
    let mut changed: Vec<(DefId, &str, &str)> = Vec::new();
    let mut unobserved = Vec::new();
    // a changed test that a record names is a fixture to rerun whatever else is chosen
    let mut rerun: BTreeSet<usize> = BTreeSet::new();
    for c in &report.changed_functions {
        rerun.extend(observed.fixture_at(&c.file, &c.function));
        // a changed test reruns itself and nothing else: which fixtures ran it says nothing
        if c.coverage == Coverage::Test {
            continue;
        }
        if observed.ran.contains_key(&c.def) {
            changed.push((c.def, c.function.as_str(), c.file.as_str()));
        } else {
            unobserved.push(json!({"file": c.file, "function": c.function, "lines": c.lines}));
        }
    }
    let defs: Vec<DefId> = changed.iter().map(|(d, _, _)| *d).collect();
    let chosen = |sel: Selection| -> Value {
        let picked: Vec<usize> = sel.fixtures.iter().chain(&rerun).copied().collect::<BTreeSet<_>>().into_iter().collect();
        let sites: Vec<TestSite> = picked.iter().map(|&f| observed.fixtures[f].site()).collect();
        let refs: Vec<&TestSite> = sites.iter().collect();
        let commands = commands(root, caches, &refs);
        let fixtures: Vec<Value> = picked
            .iter()
            .map(|&f| {
                let fx = &observed.fixtures[f];
                let covered: Vec<&(DefId, &str, &str)> =
                    changed.iter().filter(|(d, _, _)| observed.ran[d].contains(&f)).take(8).collect();
                let covers: Vec<&str> = covered.iter().map(|(_, name, _)| *name).collect();
                // how many times it ran each one - null from a probe that does not count
                let ran: Vec<Value> = covered
                    .iter()
                    .map(|&&(d, name, file)| json!({"function": name, "file": file, "calls": observed.calls(d, f)}))
                    .collect();
                json!({
                    "fixture": fx.name,
                    "file": fx.file,
                    "line": fx.line,
                    "language": fx.language,
                    "kind": fx.kind.label(),
                    "duration_ms": fx.duration_ms,
                    "cost": fx.cost(),
                    "runs": fx.runs,
                    "services": fx.services,
                    "covers": covers,
                    "ran": ran,
                    // the fixture is itself one of the changed functions
                    "changed": rerun.contains(&f),
                })
            })
            .collect();
        json!({"fixtures": fixtures, "cost": observed.cost_of(&picked), "exact": sel.exact, "commands": commands})
    };
    json!({
        "sources": observed.sources,
        "errors": observed.errors,
        "records": observed.records,
        "bad_lines": observed.bad_lines,
        "fixtures": observed.fixtures.len(),
        "unmatched_files": observed.unmatched_files.len(),
        "unmatched": observed.unmatched,
        "default": "safe",
        "safe": chosen(observed.safe(&defs)),
        "minimal": chosen(observed.minimal(&defs)),
        "observed_functions": defs.len(),
        // changed functions no recorded fixture ran - the static `run` list is all there is for these
        "unobserved": unobserved,
        "note": "Fixtures a recorded run saw execute the changed functions. The static `run` list still \
                 stands beside it: a test written since the recording exists only in the source.",
    })
}
