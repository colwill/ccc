use crate::contracts::ContractIndex;
use crate::coverage;
use crate::model::FileCache;
use crate::changes::{self, ChangesConfig};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

mod complexity;
mod flame;
mod hot;
mod lint;
mod service;
mod targets;
mod triggers;

pub use crate::graph::{build_graph, build_graph_over, Graph, NodeId};
pub use lint::rule_catalogue;
pub use service::{service_ctx, services, ServiceCtx};
pub use targets::test_kind_rubric;

use complexity::complexity_table;
use flame::flame;
use hot::{cycles, deepest_chains};
use lint::lints;
use targets::test_targets;
use triggers::{observed_triggers, test_triggers, triggered};

pub const SCHEMA: &str = "ccc-insights/v1";

// bounds so a large repo cannot produce an unbounded page; every cap that
// actually bites is reported in the payload as `truncated`
const FLAME_NODES: usize = 1200;
const FLAME_DEPTH: usize = 14;
const TOP_N: usize = 25;
const MAX_LINTS: usize = 400;
// per-service flame graphs, so a wide service map cannot blow up the page
const MAX_FLAME_GROUPS: usize = 12;
// call sites listed per service edge in the explorer
const MAX_EDGE_SITES: usize = 60;
// recommended test targets kept in the payload
const MAX_TARGETS: usize = 60;
// Functions listed in the complexity table. Far larger than the other caps
// because this one is filtered by the reader rather than ranked for them, and
// a filter over a truncated list quietly lies about what is there.
const MAX_COMPLEXITY_ROWS: usize = 2000;

// The branch's change set against `base`, working tree included: an uncommitted edit has to count.
// what the change set is asked for: the working tree against `base`, with the request behind each change
fn change_opts(base: Option<&str>) -> changes::ChangesOptions {
    changes::ChangesOptions {
        // `ccc insights --base` passes one, so a page built on the default
        // branch can diff against a tag instead of against itself
        base: base.map(str::to_string),
        service_flags: Vec::new(),
        worktree: true,
        prompts: true,
        deps: false,
    }
}

// Analyse `root` from scratch: walk, parse and build the payload
pub fn analyse(root: &Path, root_label: &str, base: Option<&str>) -> anyhow::Result<Value> {
    let files = crate::scan::collect_files(root)?;
    let caches = crate::scan::build_caches(root, &files);
    let report = insights(&caches, root, root_label, &crate::render::now_ts(), base);
    // a large map takes a while to free, and the caller only wants the report
    std::thread::spawn(move || drop(caches));
    Ok(report)
}

// The call graph of the project at `root`, read through its manifests as the reports read it: a crate path
// resolves, and no call lands in a crate its own is not built against
pub fn build_graph_at<'a>(root: &Path, caches: &'a [FileCache], contracts: &ContractIndex) -> Graph<'a> {
    let reach = changes::reach_through(caches, &changes::manifest_files(root));
    let g = build_graph_over(caches, contracts, &reach);
    // the tables are large, and nothing reads them from here on
    std::thread::spawn(move || drop(reach));
    g
}

// Build the whole insights payload for a parsed map.
pub fn insights(
    caches: &[FileCache],
    root: &Path,
    root_label: &str,
    generated: &str,
    // diff base for the test triggers; `None` resolves to origin/main
    base: Option<&str>,
) -> Value {
    let started = Instant::now();
    let contracts = ContractIndex::for_root(root, caches);
    // each manifest's identity and directory, and each crate's dependencies: what `mycrate::parse` and
    // `crate::parse` resolve through, and which crates a call may land in at all
    let manifests = changes::manifest_files(root);
    let change_opts = change_opts(base);
    // The graph, the coverage relation and the git half of the change set read
    // nothing of each other's, so they are built side by side. The coverage
    // relation follows the same evidence rules as the graph and is shared by
    // every section that reports what a test reaches.
    // where a recorded run's records live, when the project names any
    let sources = ChangesConfig::load(root).map(|c| c.observed).unwrap_or_default();
    let (g, mut cov, prepared, observed) = std::thread::scope(|s| {
        let prepared = s.spawn(|| changes::prepare(root, &change_opts));
        let observed = s.spawn(|| crate::observed::load(root, &sources, caches));
        // what qualifiers name and what each file imports, built once for the graph and coverage alike
        let reach = changes::reach_through(caches, &manifests);
        let (g, cov) = std::thread::scope(|inner| {
            let cov = inner.spawn(|| coverage::build_over(caches, &contracts, &reach));
            (build_graph_over(caches, &contracts, &reach), joined(cov))
        });
        // the tables are large, and nothing reads them from here on
        std::thread::spawn(move || drop(reach));
        (g, cov, joined(prepared), joined(observed))
    });
    cov.observe(&observed);
    let ctx = service_ctx(&g, root);
    let n = g.nodes.len();
    // each file's path as text, written once rather than per sort comparison
    let paths: Vec<String> = caches.iter().map(|c| crate::paths::path_str(&c.rel_path)).collect();
    let path = |i: usize| paths[g.node_file(i)].as_str();

    // roots: nothing *else* calls them - a self-recursive function with no
    // other caller is still an entry point. Test functions are roots too, but
    // they drown out the application tree, so they are ranked last :)
    let mut roots: Vec<usize> = (0..n).filter(|&i| g.is_root(i)).collect();
    roots.sort_by_cached_key(|&i| {
        (
            g.is_test(i),
            std::cmp::Reverse(g.out[i].len()),
            path(i),
            g.func(i).line,
        )
    });

    // every section from here on only reads the graph and the maps beside it - each gets a thread of its own
    std::thread::scope(|s| {
        let change_part = s.spawn(|| {
            // The change set is computed once, here, and every consumer refers
            // to this one copy: the `changes` section below, the trigger list,
            // and the ranked targets that back it. It used to be recomputed
            // inside `test_triggers` and restated in its output, which made the
            // same facts arrive twice.
            let change_set = prepared
                .and_then(|p| changes::assemble(root, root_label, &change_opts, caches, p, Some((&contracts, &cov, &g))))
                .map_err(|e| format!("{e:#}"));
            // The trigger walk runs first: its gap list is exactly the set of
            // target rows that must survive truncation, since `add` cites them
            // by id alone.
            let trig = change_set.as_ref().ok().map(|r| triggered(&g, &cov, r));
            let must_keep: BTreeSet<(String, String)> = trig
                .as_ref()
                .map(|t| {
                    t.gaps
                        .iter()
                        .map(|(file, function, _)| (file.clone(), function.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let targets = test_targets(&g, &cov, &ctx, &must_keep);
            let (changes_section, triggers) = match (&change_set, &trig) {
                (Ok(r), Some(t)) => {
                    let mut triggers = test_triggers(root, caches, r, t, &targets);
                    // only where records were looked for, so a project without them reads as it always has
                    if observed.configured() {
                        triggers["observed"] = observed_triggers(root, r, caches, &observed);
                    }
                    (serde_json::to_value(r).unwrap_or(Value::Null), triggers)
                }
                // no git, no base ref, shallow clone: say why rather than render
                // an empty tab that reads as "nothing to run"
                _ => {
                    let reason = change_set.as_ref().err().cloned().unwrap_or_default();
                    let why = json!({
                        "available": false,
                        "reason": reason,
                        "hint": "The change set diffs the branch against its base. In CI, fetch history \
                                 (actions/checkout with fetch-depth: 0); locally, make sure the branch \
                                 has an upstream such as origin/main.",
                    });
                    (why.clone(), why)
                }
            };
            (changes_section, targets, triggers)
        });
        let flames = s.spawn(|| {
            let mut budget = FLAME_NODES;
            let (tree, flame_truncated) = flame(&g, &ctx, &roots, &mut budget);
            // One flame graph per service that declares dependencies in
            // map.json - those are the services whose call trees are expected
            // to leave their own boundary. With no `deps` declared, every
            // service gets one instead, so the view is not empty just because
            // nobody filled in the config - but not when the grouping
            // degenerated to one unit per file, where it would just redraw the
            // same tree once per module.
            let flame_keys: Vec<String> = if !ctx.relatives.is_empty() {
                ctx.relatives.keys().cloned().collect()
            } else if ctx.per_file {
                Vec::new()
            } else {
                ctx.map.keys().cloned().collect()
            };
            let mut groups = vec![json!({
                "service": "(whole map)",
                "declares": Value::Null,
                "roots": tree,
                "truncated": flame_truncated,
            })];
            for key in flame_keys.iter().take(MAX_FLAME_GROUPS) {
                // a service's entry points: called by nobody, or only from
                // outside it. Those are the frames a caller in another service
                // actually lands on.
                let svc_roots: Vec<usize> = (0..n)
                    .filter(|&i| ctx.of_node(&g, i) == Some(key.as_str()))
                    .filter(|&i| {
                        g.into[i]
                            .iter()
                            .all(|&c| c == i || ctx.of_node(&g, c) != Some(key.as_str()))
                    })
                    .collect();
                let mut b = FLAME_NODES;
                let (t, cut) = flame(&g, &ctx, &svc_roots, &mut b);
                groups.push(json!({
                    "service": key,
                    "declares": ctx.relatives.get(key),
                    "roots": t,
                    "truncated": cut,
                }));
            }
            (groups, flame_keys.len() > MAX_FLAME_GROUPS)
        });
        let lint_part = s.spawn(|| lints(&g));
        let chains = s.spawn(|| deepest_chains(&g, &roots));
        let cycle_rows = s.spawn(|| cycles(&g));
        let service_map = s.spawn(|| services(&g, &ctx));
        let complexity = s.spawn(|| complexity_table(&g, &ctx));

        // the rankings, on this thread while the others run
        let (most_called, widest, most_complex) = {
            let mut by_callers: Vec<usize> = (0..n).collect();
            by_callers.sort_by_key(|&i| {
                (
                    std::cmp::Reverse(g.into[i].len()),
                    std::cmp::Reverse(g.call_sites[i]),
                    path(i),
                )
            });
            let mut by_fanout: Vec<usize> = (0..n).collect();
            by_fanout.sort_by_key(|&i| (std::cmp::Reverse(g.out[i].len()), path(i)));
            let mut by_complexity: Vec<usize> = (0..n).collect();
            by_complexity.sort_by_key(|&i| (std::cmp::Reverse(g.func(i).metrics.complexity()), path(i)));

            let row = |i: usize| {
                let f = g.func(i);
                json!({
                    "name": f.name,
                    "file": g.file(i),
                    "line": f.line,
                    "callers": g.into[i].len(),
                    "call_sites": g.call_sites[i],
                    "calls": g.out[i].len(),
                    "lines": f.metrics.body_lines,
                    "complexity": f.metrics.complexity(),
                    "loop_depth": f.metrics.max_loop_depth(),
                    "recursive": f.metrics.recursive,
                    "language": g.lang(i).as_str(),
                    "test": g.is_test(i),
                })
            };
            let take = |v: &Vec<usize>, pred: &dyn Fn(usize) -> bool| {
                v.iter()
                    .copied()
                    .filter(|&i| pred(i))
                    .take(TOP_N)
                    .map(row)
                    .collect::<Vec<_>>()
            };
            // module frames are callers, not functions, so they carry the
            // `most_called` counts without ever being ranked as a row
            (
                take(&by_callers, &|i| !g.into[i].is_empty() && !g.is_module(i)),
                take(&by_fanout, &|i| !g.out[i].is_empty() && !g.is_module(i)),
                take(&by_complexity, &|i| !g.is_test(i) && !g.is_module(i)),
            )
        };

        // per-language totals, so the UI can say which rules even apply
        let mut langs: BTreeMap<&str, (usize, usize, usize, usize)> = BTreeMap::new();
        for c in caches {
            let e = langs.entry(c.language.as_str()).or_default();
            e.0 += 1;
            e.1 += c.funcs.len();
            e.2 += c.funcs.iter().map(|f| f.metrics.complexity()).sum::<usize>();
            e.3 += c.lines;
        }
        let total_lines: usize = caches.iter().map(|c| c.lines).sum();
        let edge_count: usize = g.out.iter().map(|s| s.len()).sum();

        let (changes_section, targets, triggers) = joined(change_part);
        let (groups, groups_truncated) = joined(flames);
        let (lint_rows, lints_truncated) = joined(lint_part);
        let (chains, cycle_rows) = (joined(chains), joined(cycle_rows));
        let (service_map, complexity) = (joined(service_map), joined(complexity));
        json!({
            "schema": SCHEMA,
            "root": root_label,
            // when the map this was computed from was parsed
            "generated": generated,
            // how long this analysis took, measured over the whole build above
            "took_ns": started.elapsed().as_nanos() as u64,
            "totals": {
                "files": caches.len(),
                // source lines across every mapped file
                "lines": total_lines,
                // definitions only - the module frames the graph adds for
                // top-level code are nodes, but nobody wrote them as functions
                "functions": caches.iter().map(|c| c.funcs.len()).sum::<usize>(),
                "edges": edge_count,
                "roots": roots.len(),
            },
            "languages": langs.iter().map(|(name, (files, funcs, cx, lines))| json!({
                "language": name,
                "files": files,
                "funcs": funcs,
                "lines": lines,
                "avg_complexity": if *funcs == 0 { 0.0 } else { *cx as f64 / *funcs as f64 },
            })).collect::<Vec<_>>(),
            "flame": {
                // one group per service declaring deps, plus the whole map
                "groups": groups,
                "groups_truncated": groups_truncated,
                "note": "static call tree - `value` counts reachable call sites, not time. \
                         Recursion is cut where it repeats. A highlighted frame is one the \
                         call reached by leaving its caller's service.",
            },
            "hot": {
                "most_called": most_called,
                "widest": widest,
                "most_complex": most_complex,
                "deepest_chains": chains,
                "cycles": cycle_rows,
                "note": "structural, not measured: ranks by call-graph shape, not execution frequency.",
            },
            "services": service_map,
            "complexity": complexity,
            // the one canonical change set; `test_triggers` refers to it
            "changes": changes_section,
            "test_targets": targets,
            "test_triggers": triggers,
            "lints": {
                "findings": lint_rows,
                "truncated": lints_truncated,
                "rules": rule_catalogue(),
                "note": "syntax-level heuristics with no type or data-flow information. \
                         Every finding cites the measurement it came from - verify before acting.",
            },
        })
    })
}

// a section's result, or its panic carried on to the caller as if it had run here
fn joined<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

#[cfg(test)]
mod tests;
