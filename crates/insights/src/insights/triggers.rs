use super::targets::target_id;
use super::Graph;
use crate::changes;
use crate::coverage::{CoverageIndex, DefId, TestSite};
use crate::model::FileCache;
use crate::observed::{Observed, Selection};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

// How a runner selects a single test, per language. Emitted so a CI job can
// paste the command rather than re-deriving it from the test list.
fn run_command(language: &str, tests: &[&TestSite]) -> Option<(String, &'static str)> {
    if tests.is_empty() {
        return None;
    }
    let names: Vec<&str> = tests.iter().map(|t| t.name.as_str()).collect();
    Some(match language {
        // Bare substring filters, *not* `--exact`: exact matching wants the
        // full module path (`extract::tests::foo`), which the map does not
        // record - and a command that silently selects zero tests is the worst
        // possible failure for a trigger list.
        "rust" => (
            format!("cargo test -- {}", names.join(" ")),
            "substring filters, so a name that is a prefix of another test selects both -              erring toward running more. Needs Rust 1.68+ for multiple filters.",
        ),
        "go" => {
            let dirs: BTreeSet<&str> = tests
                .iter()
                .map(|t| t.file.rsplit_once('/').map(|(d, _)| d).unwrap_or("."))
                .collect();
            (
                format!(
                    "go test -run '^({})$' {}",
                    names.join("|"),
                    dirs.iter().map(|d| format!("./{d}")).collect::<Vec<_>>().join(" ")
                ),
                "anchored, so only these test functions run.",
            )
        }
        "python" => (
            format!("pytest -k \"{}\"", names.join(" or ")),
            "`-k` matches against test ids by substring.",
        ),
        "javascript" | "typescript" | "tsx" => {
            // BDD labels arrive as `it("charges a fee")`; jest selects on the
            // title, so the label is what goes through
            let labels: Vec<String> = names
                .iter()
                .map(|n| {
                    n.split_once('(')
                        .and_then(|(_, r)| r.strip_suffix(')'))
                        .map(|l| l.trim_matches('"').to_string())
                        .unwrap_or_else(|| (*n).to_string())
                })
                .collect();
            (
                format!("npx jest -t \"{}\"", labels.join("|")),
                "`-t` matches the test *title*. Exported test helpers that are not \
                 `it`/`test` blocks will not be selected by it.",
            )
        }
        "cpp" => (
            format!("ctest -R '{}'", names.join("|")),
            "ctest selects by *registered* test name. gtest tests are named `Suite.Name` and Catch2 \
             tests by their title, as `gtest_discover_tests` and `catch_discover_tests` register them; \
             adjust if your suite registers them differently.",
        ),
        "csharp" => (
            format!(
                "dotnet test --filter \"{}\"",
                names.iter().map(|n| format!("Name={n}")).collect::<Vec<_>>().join("|")
            ),
            "`Name=` matches the test method's name exactly, under xUnit, NUnit and MSTest alike.",
        ),
        "zig" => {
            // a test block is named `test("charges a fee")`; the runner filters on the title
            let titles: Vec<&str> = names
                .iter()
                .map(|n| n.strip_prefix("test(\"").and_then(|r| r.strip_suffix("\")")).unwrap_or(n))
                .collect();
            let files: BTreeSet<&str> = tests.iter().map(|t| t.file.as_str()).collect();
            (
                files
                    .iter()
                    .map(|f| {
                        let filters: Vec<String> = titles.iter().map(|t| format!("--test-filter \"{t}\"")).collect();
                        format!("zig test {f} {}", filters.join(" "))
                    })
                    .collect::<Vec<_>>()
                    .join(" && "),
                "`--test-filter` matches test titles by substring, one file at a time.",
            )
        }
        "odin" => {
            let dirs: BTreeSet<&str> = tests
                .iter()
                .map(|t| t.file.rsplit_once('/').map(|(d, _)| d).unwrap_or("."))
                .collect();
            (
                dirs.iter()
                    .map(|d| format!("odin test {d} -define:ODIN_TEST_NAMES={}", names.join(",")))
                    .collect::<Vec<_>>()
                    .join(" && "),
                "`ODIN_TEST_NAMES` takes procedure names, optionally `package.name`.",
            )
        }
        _ => return None,
    })
}

// The trigger walk, run before the recommendations so its gap list can pin the
// `test_targets` rows those gaps cite. Splitting it out is what keeps the two
// sections consistent: one walk decides both what runs and what is missing.
pub(super) struct Triggered {
    // (test, call hops from the change, which impacted functions it names)
    run: Vec<(TestSite, usize, BTreeSet<String>)>,
    // changed functions no test reaches at all, in report order
    pub(super) gaps: Vec<(String, String, Vec<usize>)>,
    // every distinct test in the map, for the "just run everything" call
    total_tests: usize,
    any_change: bool,
}

pub(super) fn triggered(g: &Graph, cov: &CoverageIndex, report: &changes::ChangesReport) -> Triggered {
    // changed function names -> graph nodes. A changed test is run, not traced:
    // what calls a test is other tests, and its edit is no reason to run them.
    let mut seeds: Vec<usize> = Vec::new();
    for i in 0..g.nodes.len() {
        if g.is_test(i) {
            continue;
        }
        let f = g.func(i);
        let file = g.file(i);
        if report
            .changed_functions
            .iter()
            .any(|c| c.function == f.name && c.file == file)
        {
            seeds.push(i);
        }
    }

    // walk upwards: everything that (transitively) calls a changed function
    let mut distance: BTreeMap<usize, usize> = BTreeMap::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    for &s in &seeds {
        distance.insert(s, 0);
        queue.push_back(s);
    }
    while let Some(v) = queue.pop_front() {
        let d = distance[&v];
        if d >= 8 {
            continue; // far enough that the link stops being meaningful
        }
        for &caller in &g.into[v] {
            if let std::collections::btree_map::Entry::Vacant(slot) = distance.entry(caller) {
                slot.insert(d + 1);
                queue.push_back(caller);
            }
        }
    }

    // A test is triggered when it covers anything in the impacted set. The
    // last hop uses the same evidence rule as the rest of the report: a test
    // that merely shares a name with an impacted function is not selected.
    let mut by_test: BTreeMap<(String, String), (TestSite, usize, BTreeSet<String>)> =
        BTreeMap::new();
    for (&node, &d) in &distance {
        if g.is_test(node) {
            continue;
        }
        let name = g.name(node).to_string();
        for r in cov.covering(g.node_def(node)) {
            let key = (r.site.file.clone(), r.site.name.clone());
            let entry = by_test
                .entry(key)
                .or_insert_with(|| (r.site.clone(), d, BTreeSet::new()));
            entry.1 = entry.1.min(d);
            if entry.2.len() < 8 {
                entry.2.insert(name.clone());
            }
        }
    }
    let mut run: Vec<(TestSite, usize, BTreeSet<String>)> = by_test.into_values().collect();
    run.sort_by(|a, b| (a.1, &a.0.file, &a.0.name).cmp(&(b.1, &b.0.file, &b.0.name)));

    // Changed functions no test reaches: the gaps a pipeline should fail on. The change set labelled each
    // one off this same graph, so the gaps are exactly its `untested` - a changed *test* is labelled a test,
    // never a gap, since `test_targets` never ranks one and the advice could not be acted on.
    let gaps: Vec<(String, String, Vec<usize>)> = report
        .changed_functions
        .iter()
        .filter(|c| c.coverage == changes::Coverage::Untested)
        .map(|c| (c.file.clone(), c.function.clone(), c.lines.to_vec()))
        .collect();

    Triggered {
        run,
        gaps,
        // every test in the map, not only the ones whose calls resolved: this
        // is the denominator for "just run everything", so gating what counts
        // as coverage must not quietly shrink the suite it compares against
        total_tests: cov.total_tests(),
        any_change: !report.changed_functions.is_empty(),
    }
}

// Which tests a change makes necessary: any test referencing a changed function or a transitive caller,
// ranked by call-hop `distance`. The change set itself is not restated; it lives under `changes`.
pub(super) fn test_triggers(report: &changes::ChangesReport, trig: &Triggered, targets: &Value) -> Value {
    let Triggered {
        run,
        gaps,
        total_tests,
        any_change,
    } = trig;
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

    // one runnable command per language present in the triggered set
    let mut by_lang: BTreeMap<&str, Vec<&TestSite>> = BTreeMap::new();
    for (t, _, _) in run {
        by_lang.entry(t.language).or_default().push(t);
    }
    let commands: Vec<Value> = by_lang
        .iter()
        .filter_map(|(lang, tests)| {
            run_command(lang, tests).map(|(command, caveat)| {
                json!({
                    "language": lang,
                    "command": command,
                    "selects": tests.len(),
                    "caveat": caveat,
                })
            })
        })
        .collect();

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
        "run": run.iter().map(|(t, d, covers)| json!({
            "test": t.name,
            "file": t.file,
            "line": t.line,
            "language": t.language,
            "distance": d,
            // why this test is in the list
            "covers": covers.iter().collect::<Vec<_>>(),
            "reason": if *d == 0 {
                format!("references {}, which changed", covers.iter().take(3).cloned().collect::<Vec<_>>().join(", "))
            } else {
                format!("reaches the change through {d} call hop(s) via {}",
                        covers.iter().take(3).cloned().collect::<Vec<_>>().join(", "))
            },
        })).collect::<Vec<_>>(),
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
            "direct": run.iter().filter(|(_, d, _)| *d == 0).count(),
        },
        "note": "Tests are matched to changes by name through the call graph, so this is the \
                 estimated set worth running, not proof that running it covers the change.",
        "changed_note": if *any_change {
            "changed functions are diffed against the merge-base, including uncommitted edits"
        } else {
            "no change(s) detected, create a branch from base first."
        },
    })
}

// What a recorded run saw - the fixtures that executed the change, as the safe set and the cheapest cover.
// It adds to the static `run` list: a test written since the recording exists only in the source.
pub(super) fn observed_triggers(report: &changes::ChangesReport, caches: &[FileCache], observed: &Observed) -> Value {
    let by_path: BTreeMap<String, usize> =
        caches.iter().enumerate().map(|(i, c)| (crate::paths::path_str(&c.rel_path), i)).collect();
    let mut changed: Vec<(DefId, &str, &str)> = Vec::new();
    let mut unobserved = Vec::new();
    // a changed test that a record names is a fixture to rerun whatever else is chosen
    let mut rerun: BTreeSet<usize> = BTreeSet::new();
    for c in &report.changed_functions {
        let Some(&fi) = by_path.get(&c.file) else { continue };
        let Some(ki) = caches[fi].funcs.iter().position(|f| f.name == c.function && f.start_line == c.lines[0]) else {
            continue;
        };
        rerun.extend(observed.fixture_at(&c.file, &c.function));
        // a changed test reruns itself and nothing else: which fixtures ran it says nothing
        if crate::conventions::is_test_code(&c.file, caches[fi].funcs[ki].test_ctx, &c.function) {
            continue;
        }
        if observed.ran.contains_key(&(fi, ki)) {
            changed.push(((fi, ki), c.function.as_str(), c.file.as_str()));
        } else {
            unobserved.push(json!({"file": c.file, "function": c.function, "lines": c.lines}));
        }
    }
    let defs: Vec<DefId> = changed.iter().map(|(d, _, _)| *d).collect();
    let chosen = |sel: Selection| -> Value {
        let picked: Vec<usize> = sel.fixtures.iter().chain(&rerun).copied().collect::<BTreeSet<_>>().into_iter().collect();
        let mut by_lang: BTreeMap<&str, Vec<TestSite>> = BTreeMap::new();
        for &f in &picked {
            let site = observed.fixtures[f].site();
            by_lang.entry(site.language).or_default().push(site);
        }
        let commands: Vec<Value> = by_lang
            .iter()
            .filter_map(|(lang, sites)| {
                let refs: Vec<&TestSite> = sites.iter().collect();
                run_command(lang, &refs).map(|(command, caveat)| {
                    json!({"language": lang, "command": command, "selects": sites.len(), "caveat": caveat})
                })
            })
            .collect();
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
