use super::branch::Prepared;
use super::definitions;
use super::edges::{detect_edges, impact_closure, merge_rpc_edges};
use super::manifests::{manifest_files, reach_through, uncovered};
use super::minimal::minimal_tests;
use super::resolve::build_indexes;
use super::services::assign;
use super::{
    ChangedFile, ChangedFunction, ChangesCounts, ChangesOptions, ChangesReport, Coverage, TestedBySite, SCHEMA,
};
use crate::contracts::ContractIndex;
use crate::conventions::is_test_code;
use crate::coverage::{self, TestRef, MAX_TESTED_BY};
use crate::graph::{build_graph_over, Graph, Uncertain, MAX_HOPS};
use crate::model::FileCache;
use crate::paths::path_str;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// callers named per `reachable` function: the nearest ones a test calls, which say where to look
const MAX_VIA: usize = 8;

// one test, addressed, with what tied it to the function it covers
fn tested_by_site(r: &TestRef) -> TestedBySite {
    TestedBySite {
        test: r.site.name.clone(),
        file: r.site.file.clone(),
        line: r.site.line,
        language: r.site.language.to_string(),
        evidence: r.evidence.label().to_string(),
        calls: r.calls,
        via: r.via.clone(),
        owner: r.site.owner.clone(),
    }
}

// The half of a change report that reads the parsed map. `built` hands in a contract index, coverage
// relation and call graph the caller already has, so `insights` does not build them twice.
pub fn assemble(
    root: &Path,
    root_label: &str,
    opts: &ChangesOptions,
    caches: &[FileCache],
    prepared: Prepared,
    built: Option<(&ContractIndex, &coverage::CoverageIndex, &Graph<'_>)>,
) -> Result<ChangesReport> {
    let _ = opts;
    let Prepared {
        config,
        matchers,
        service_names,
        base_label,
        base_sha,
        head_sha,
        statuses,
        hunks,
        removed,
        uncommitted,
        deps,
        telemetry,
        secrets,
        turns,
        attribution,
    } = prepared;
    // the rpcs every schema declares, and the code in any language tied to them
    let own_contracts;
    let contracts = match built {
        Some((contracts, _, _)) => contracts,
        None => {
            own_contracts = ContractIndex::build(caches, &crate::contracts::load_schemas(root, &config.contracts));
            &own_contracts
        }
    };

    let manifests = manifest_files(root);
    let uncovered_projects = uncovered(&manifests, &matchers);
    // What a qualifier can name, what each file imports from where, and what each crate is built against: read
    // the same way by coverage, the call graph and the service edges, so a call cannot reach one thing in one
    // report and another in the next
    let reach = reach_through(caches, &manifests);
    // Coverage and the service edges each read the map and not each other, so
    // they are built side by side.
    let (own, edges, symbol_callers, unresolved_calls) = std::thread::scope(|s| {
        // which tests reach which definitions, and the call graph that carries a test's reach up through
        // callers - one relation, shared with `insights`, so the two reports cannot disagree about it
        let own = s.spawn(|| {
            built.is_none().then(|| {
                let (g, mut cov) = std::thread::scope(|inner| {
                    let cov = inner.spawn(|| coverage::build_over(caches, contracts, &reach));
                    let g = build_graph_over(caches, contracts, &reach);
                    (g, cov.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                });
                // what a recorded run saw each test execute, on top of what the source shows
                cov.observe(&crate::observed::load(root, &config.observed, caches));
                (g, cov)
            })
        });
        // cross-service edges + per-symbol caller map
        // one service and no relatives leaves nothing to cross into - the case with no `.ccc/map.json`
        let (mut edges, mut symbol_callers, mut unresolved_calls) =
            if matchers.len() < 2 && config.relatives.is_empty() {
                (Vec::new(), BTreeMap::new(), Vec::new())
            } else {
                detect_edges(&build_indexes(root, caches, &matchers, &reach), &config.relatives)
            };
        merge_rpc_edges(&mut edges, &mut symbol_callers, &mut unresolved_calls, caches, &matchers, contracts);
        let own = own.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
        (own, edges, symbol_callers, unresolved_calls)
    });
    // the tables are large, and nothing reads them from here on
    std::thread::spawn(move || drop(reach));
    let (cov, g) = match (built, &own) {
        (Some((_, cov, g)), _) => (cov, g),
        (None, Some((g, cov))) => (cov, g),
        (None, None) => unreachable!("built above when none was handed in"),
    };

    // changed files -> services
    let mut changed_files = Vec::new();
    let mut unassigned = BTreeSet::new();
    let mut changed_services = BTreeSet::new();
    for (status, path) in &statuses {
        let services = assign(&matchers, path);
        if services.is_empty() {
            unassigned.insert(path.clone());
        }
        for s in &services {
            changed_services.insert(s.clone());
        }
        changed_files.push(ChangedFile {
            path: path.clone(),
            status: status.clone(),
            services,
            uncommitted: uncommitted.contains(path),
            prompted_by: attribution.by_file.get(path).cloned().unwrap_or_default(),
        });
    }
    changed_files.sort_by(|a, b| a.path.cmp(&b.path));
    changed_files.dedup_by(|a, b| a.path == b.path && a.status == b.status);

    // what the diff did beside the functions still standing: what it took out, and what it changed in types,
    // constants and module-level code - read on the base side as well as the head
    let beyond = definitions::beyond(root, caches, &hunks, &removed, &matchers);
    drop(removed);

    // changed functions: hunk ranges vs function spans, decorators and attributes included. A pure deletion is
    // the gap it left, so it touches a function holding lines on both sides of it and not the one above it;
    // lines taken out of a function's edge - a decorator, its last lines - are found on the base side.
    let mut changed_functions = Vec::new();
    for (fi, cache) in caches.iter().enumerate() {
        let rel = path_str(&cache.rel_path);
        let Some(ranges) = hunks.get(&rel) else { continue };
        let services = assign(&matchers, &rel);
        for (ki, f) in cache.funcs.iter().enumerate() {
            let touched = ranges
                .iter()
                .any(|&(s, e)| s <= f.end_line && f.head() <= e)
                || beyond.touched.contains(&(fi, ki));
            if !touched {
                continue;
            }
            // A test is the coverage, so whether a test covers it is never asked:
            // it reads as tested, naming no test (the shape the editor reads as
            // "this is test code").
            let is_test = is_test_code(&rel, f.test_ctx, &f.name);
            // Coverage is looked up by *definition*, not by name: two functions
            // sharing a name - in another module, or another language - are two
            // different things, and only one of them is the one that changed.
            let def = (fi, ki);
            let mut covering = if is_test { Vec::new() } else { cov.tested_by(def) };
            covering.truncate(MAX_TESTED_BY);
            let direct = !is_test && cov.is_covered(def);
            // A test reaches more than it calls: a helper only its tested caller calls runs under that test.
            // The walk goes up the same graph `insights` triggers tests from, so the two cannot disagree.
            let reaching = (!is_test && !direct).then(|| g.tests_reaching(cov, def, MAX_HOPS)).flatten();
            // Nothing known to reach it: what may - a call that answers to it among other definitions - and
            // test code that does but names no test. Said as it is, never promoted to coverage.
            let uncertain = (!is_test && !direct && reaching.is_none())
                .then(|| g.uncertain_reaching(cov, def, MAX_HOPS))
                .unwrap_or_default();
            let (coverage, distance) = match (is_test, direct, &reaching) {
                (true, _, _) => (Coverage::Test, None),
                (_, true, _) => (Coverage::Direct, Some(0)),
                (_, _, Some(r)) => (Coverage::Reachable, Some(r.hops)),
                _ if !uncertain.unattributed.is_empty() => (Coverage::Unattributed, None),
                _ if !uncertain.maybe.is_empty() => (Coverage::Uncertain, None),
                _ => (Coverage::Untested, None),
            };
            let tested = matches!(coverage, Coverage::Direct | Coverage::Reachable | Coverage::Test);
            let tested_by: Vec<String> =
                covering.iter().map(|r| r.site.name.clone()).collect();
            let tested_by_sites: Vec<TestedBySite> = covering.iter().map(tested_by_site).collect();
            let Uncertain { maybe, mut unattributed } = uncertain;
            unattributed.truncate(MAX_TESTED_BY);
            let maybe_tested_by: Vec<TestedBySite> = maybe.iter().take(MAX_TESTED_BY).map(tested_by_site).collect();
            let reached_via: Vec<String> = reaching
                .iter()
                .flat_map(|r| r.via.iter().map(|&i| g.name(i).to_string()))
                .collect::<BTreeSet<String>>()
                .into_iter()
                .take(MAX_VIA)
                .collect();
            let reached_by: Vec<TestedBySite> =
                reaching.iter().flat_map(|r| r.tests.iter().take(MAX_TESTED_BY).map(tested_by_site)).collect();
            let called_from: Vec<String> = symbol_callers
                .get(&f.name)
                .map(|callers| {
                    callers
                        .iter()
                        .filter(|c| !services.contains(c))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            // A file-wide reference explains every span in it
            let prompted_by: Vec<crate::prompts::PromptRef> = attribution
                .by_file
                .get(&rel)
                .map(|refs| {
                    refs.iter()
                        .filter(|r| r.covers(f.start_line, f.end_line))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            changed_functions.push(ChangedFunction {
                def,
                services: services.clone(),
                file: rel.clone(),
                function: f.name.clone(),
                lines: [f.start_line, f.end_line],
                prompted_by,
                tested,
                coverage,
                distance,
                reached_via,
                reached_by,
                tested_by,
                tested_by_sites,
                maybe_tested_by,
                unattributed,
                called_from,
            });
        }
    }
    changed_functions.sort_by(|a, b| (&a.file, a.lines[0]).cmp(&(&b.file, b.lines[0])));
    // the fewest tests that run every change a test is known to reach, off the same graph as the labels
    let minimal = minimal_tests(root, caches, g, cov, &changed_functions);

    // impact closure over reverse edges
    let impact = impact_closure(&changed_services, &edges);
    let services_to_test: Vec<String> = impact.iter().map(|i| i.service.clone()).collect();

    // what no test reaches at all - a function tested only through its callers is not here
    let untested: Vec<ChangedFunction> = changed_functions
        .iter()
        .filter(|f| f.coverage == Coverage::Untested)
        .cloned()
        .collect();

    let counts = ChangesCounts {
        services_to_test: services_to_test.len(),
        changed_files: changed_files.len(),
        changed_functions: changed_functions.len(),
        reachable: changed_functions.iter().filter(|f| f.coverage == Coverage::Reachable).count(),
        unattributed: changed_functions.iter().filter(|f| f.coverage == Coverage::Unattributed).count(),
        uncertain: changed_functions.iter().filter(|f| f.coverage == Coverage::Uncertain).count(),
        untested: untested.len(),
        deleted_functions: beyond.deleted_functions.len(),
        changed_definitions: beyond.changed_definitions.len(),
        module_code: beyond.module_code.len(),
        unresolved_calls: unresolved_calls.len(),
        external_test_calls: cov.external_calls(),
        unresolved_test_calls: cov.unresolved_calls(),
        prompted_functions: changed_functions
            .iter()
            .filter(|f| !f.prompted_by.is_empty())
            .count(),
        unattributed_files: attribution.unattributed.len(),
        telemetry_changes: telemetry.changes.len(),
        telemetry_breaking: telemetry.counts.breaking,
        secrets: secrets.findings.len(),
    };

    Ok(ChangesReport {
        schema: SCHEMA,
        root: root_label.to_string(),
        base: base_label,
        base_sha,
        head_sha,
        services: service_names,
        changed_files,
        changed_functions,
        deleted_functions: beyond.deleted_functions,
        changed_definitions: beyond.changed_definitions,
        module_code: beyond.module_code,
        edges,
        services_to_test,
        impact,
        untested,
        minimal_tests: minimal,
        unassigned_files: unassigned.into_iter().collect(),
        unresolved_calls,
        uncovered_projects,
        turns,
        unattributed: attribution.unattributed,
        deps,
        telemetry,
        secrets,
        counts,
    })
}
