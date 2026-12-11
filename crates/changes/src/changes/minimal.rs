// The quickest tests that between them run every changed function a test is known to reach. A test is tied to
// a change the way `test_triggers` ties it - up the calls known to reach their target, at most `MAX_HOPS`, to
// every test the coverage relation credits with what is reached - so each test here is in that list too. What
// only may run a change, an `uncertain` call or test code naming no test, never counts as running it.
// A test costs what a recorded fixture costs: how long it runs, weighted by its kind - a unit test the least, a
// load test the most. Where no recorded run names a test, its path says what kind it is and nothing says how
// long it runs, so its kind alone decides.
use super::{ChangedFunction, Coverage, MinimalTest, MinimalTests, RanFunction};
use crate::commands::commands;
use crate::cover;
use crate::coverage::{CoverageIndex, DefId, TestSite};
use crate::graph::{Graph, MAX_HOPS};
use crate::model::FileCache;
use crate::observed::{run_cost, Kind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// a test as the trigger list tells tests apart: its file, the class it is in, its name
type Key = (String, Option<String>, String);

// `functions` in report order, which is the order each test lists what it runs in; `root` and `caches` place
// each test in the project its runner is run from
pub(super) fn minimal_tests(
    root: &Path,
    caches: &[FileCache],
    g: &Graph,
    cov: &CoverageIndex,
    functions: &[ChangedFunction],
) -> MinimalTests {
    // what is to run: each change a test is known to reach. A changed test is the coverage, not something
    // covered, and nothing is known to run the rest.
    let changes: Vec<&ChangedFunction> =
        functions.iter().filter(|f| matches!(f.coverage, Coverage::Direct | Coverage::Reachable)).collect();
    let mut tests: Vec<TestSite> = Vec::new();
    let mut ids: BTreeMap<Key, usize> = BTreeMap::new();
    // per test, the changes it runs, as positions in `changes`
    let mut runs: Vec<BTreeSet<usize>> = Vec::new();
    // the tests tied to each definition a walk passes, worked out once however many walks pass it
    let mut tied: BTreeMap<DefId, Vec<usize>> = BTreeMap::new();
    for (e, f) in changes.iter().enumerate() {
        let reached: Vec<DefId> = match g.position(f.def) {
            Some(start) => g.callers_within(&[start], MAX_HOPS, false).into_keys().map(|n| g.node_def(n)).collect(),
            None => vec![f.def],
        };
        for def in reached {
            let at = tied.entry(def).or_insert_with(|| {
                cov.tested_by(def)
                    .into_iter()
                    .map(|r| {
                        let key = (r.site.file.clone(), r.site.owner.clone(), r.site.name.clone());
                        *ids.entry(key).or_insert_with(|| {
                            tests.push(r.site);
                            runs.push(BTreeSet::new());
                            tests.len() - 1
                        })
                    })
                    .collect()
            });
            for &t in at.iter() {
                runs[t].insert(e);
            }
        }
    }
    // what kind of test each one is, what says so, and how long a recorded run took to run it
    let kinds: Vec<(Kind, &'static str, Option<u64>)> = tests
        .iter()
        .map(|t| match cov.recorded(t) {
            Some((kind, ms)) => (kind, "recorded", ms),
            None => (Kind::of_path(&t.file, t.language == "rust"), "path", None),
        })
        .collect();
    // the quickest set, and of sets as quick the fewest tests: each cost is scaled past what any number of
    // tests could add, then one is added apiece
    let per = tests.len() as u64 + 1;
    let costs: Vec<u64> =
        kinds.iter().map(|&(kind, _, ms)| run_cost(kind, ms).saturating_mul(per).saturating_add(1)).collect();
    let found = cover::cheapest(&runs, &costs, changes.len());
    let sites: Vec<&TestSite> = found.picked.iter().map(|&t| &tests[t]).collect();
    let commands = commands(root, caches, &sites);
    let mut chosen: Vec<MinimalTest> = found
        .picked
        .iter()
        .map(|&t| MinimalTest {
            test: tests[t].name.clone(),
            file: tests[t].file.clone(),
            line: tests[t].line,
            language: tests[t].language.to_string(),
            owner: tests[t].owner.clone(),
            kind: kinds[t].0.label(),
            kind_from: kinds[t].1,
            duration_ms: kinds[t].2,
            runs: runs[t]
                .iter()
                .map(|&e| RanFunction {
                    file: changes[e].file.clone(),
                    function: changes[e].function.clone(),
                    lines: changes[e].lines,
                })
                .collect(),
        })
        .collect();
    chosen.sort_by(|a, b| {
        b.runs.len().cmp(&a.runs.len()).then_with(|| (&a.file, &a.owner, &a.test).cmp(&(&b.file, &b.owner, &b.test)))
    });
    MinimalTests {
        tests: chosen,
        exact: found.exact,
        functions: runs.iter().flatten().collect::<BTreeSet<_>>().len(),
        changed: functions.iter().filter(|f| f.coverage != Coverage::Test).count(),
        candidates: tests.len(),
        commands,
    }
}
