use super::{Graph, ServiceCtx, MAX_TARGETS};
use crate::coverage::CoverageIndex;
use crate::par;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// Longest downstream call chain from each node. Cycles contribute nothing,
// so a recursive function does not report infinite depth.
fn depth_below(g: &Graph) -> Vec<usize> {
    let n = g.nodes.len();
    let mut memo = vec![usize::MAX; n];
    let mut on_path = vec![false; n];
    fn go(g: &Graph, i: usize, memo: &mut Vec<usize>, on_path: &mut Vec<bool>) -> usize {
        if on_path[i] {
            return 0; // a cycle adds no new depth
        }
        if memo[i] != usize::MAX {
            return memo[i];
        }
        on_path[i] = true;
        let mut best = 0;
        for &c in &g.out[i] {
            best = best.max(1 + go(g, c, memo, on_path));
        }
        on_path[i] = false;
        memo[i] = best;
        best
    }
    for i in 0..n {
        if memo[i] == usize::MAX {
            go(g, i, &mut memo, &mut on_path);
        }
    }
    memo
}

// how many covering tests a target row names before it stops listing them
const MAX_COVERED_BY: usize = 10;

// The kinds of test this recommends, and what each one is for. Published with
// the payload so the tab can explain itself.
pub fn test_kind_rubric() -> Value {
    json!([
        {"kind": "smoke-test", "for": "Does it run at all?",
         "chosen_when": "Nothing stronger applies - typically an entry point or a small helper.",
         "signals": "baseline, doubled when nothing in the map calls it"},
        {"kind": "integration-test", "for": "Does it work with its collaborators?",
         "chosen_when": "It orchestrates several other functions, or sits on top of a deep chain.",
         "signals": "call-outs x4 + call depth x3 + complexity"},
        {"kind": "contract-test", "for": "Does it still honour what its callers expect?",
         "chosen_when": "It is called from another service - a boundary someone else depends on.",
         "signals": "25 per distinct calling service; language semantics sharpen the advice, since untyped callers have no compiler checking the shape"},
        {"kind": "perf-test", "for": "Does its cost grow the way you think?",
         "chosen_when": "Nested loops, or recursion over a deep chain.",
         "signals": "loop depth squared x10 (nested iteration is superlinear), plus call depth if recursive"},
        {"kind": "load-test", "for": "Does it hold up when everything calls it at once?",
         "chosen_when": "A hot spot by call sites that also does real work (loops or acquires resources).",
         "signals": "call sites x4 + loop depth x10, but only when call sites are in the top decile and it loops or acquires resources"},
    ])
}

// recommend tests for the gaps; self explanatory
pub(super) fn test_targets(
    g: &Graph,
    cov: &CoverageIndex,
    ctx: &ServiceCtx,
    must_keep: &BTreeSet<(String, String)>,
) -> Value {
    let n = g.nodes.len();
    let depth = depth_below(g);

    // "hot" is relative to this codebase: the top decile of call sites
    let mut sites: Vec<usize> = (0..n).map(|i| g.call_sites[i]).filter(|&c| c > 0).collect();
    sites.sort_unstable();
    let hot_cut = if sites.is_empty() {
        usize::MAX
    } else {
        sites[sites.len() * 9 / 10].max(3)
    };

    // each row reads the graph and coverage alone - all written at once, kept in map order for the ranking
    let mut targets: Vec<(usize, bool, Value)> = par::map(n, |i| {
        if g.is_test(i) {
            return None; // do not recommend tests for tests
        }
        if g.is_module(i) {
            return None; // there is no module scope to call from a test
        }
        let f = g.func(i);
        let m = &f.metrics;
        let lang = g.lang(i);
        let (callers, call_outs, call_sites) = (g.into[i].len(), g.out[i].len(), g.call_sites[i]);
        let (cx, loop_depth, d) = (m.complexity(), m.max_loop_depth(), depth[i]);
        let own = ctx.of_node(g, i);
        // callers that live in another service: the boundary others depend on
        let cross_callers: Vec<&str> = g.into[i]
            .iter()
            .filter_map(|&c| ctx.of_node(g, c))
            .filter(|s| Some(*s) != own)
            .collect();
        let covering = cov.covering(g.node_def(i));
        let covered_by: Vec<String> = covering
            .iter()
            .take(MAX_COVERED_BY)
            .map(|r| r.site.name.clone())
            .collect();
        let covered_by_sites: Vec<Value> = covering
            .iter()
            .take(MAX_COVERED_BY)
            .map(|r| {
                json!({
                    "test": r.site.name,
                    "file": r.site.file,
                    "line": r.site.line,
                    "language": r.site.language,
                    "evidence": r.evidence.label(),
                })
            })
            .collect();
        let covered = cov.is_covered(g.node_def(i));

        let pinned = must_keep.contains(&(g.file(i), f.name.clone()));
        // a trivial leaf nobody calls is noise, not a gap - unless the branch
        // just changed it, in which case it is exactly the gap being looked for
        if !pinned && !covered && cx <= 1 && call_outs == 0 && callers == 0 && m.body_lines <= 3 {
            return None;
        }

        let mut why: Vec<Value> = Vec::new();
        let mut note = |factor: &str, value: usize, detail: String| {
            why.push(json!({"factor": factor, "value": value, "detail": detail}));
        };

        // Score every kind and take the strongest, rather than matching in
        // a fixed order: a recursive AST walker with 31 call-outs needs an
        // integration test, even though "recursive" also reads as a perf signal.
        let does_work = loop_depth > 0 || !m.resources.is_empty();
        let hot = call_sites >= hot_cut && does_work;
        let mut svcs: Vec<&str> = cross_callers.clone();
        svcs.sort_unstable();
        svcs.dedup();

        let scores: Vec<(&str, usize)> = vec![
            // nested iteration is superlinear, so depth counts quadratically
            ("perf-test", loop_depth * loop_depth * 10 + if m.recursive { d * 2 } else { 0 }),
            // orchestration: how much runs underneath it, and how many paths
            ("integration-test", call_outs * 4 + d * 3 + cx),
            // a boundary someone else depends on is the most expensive to break
            ("contract-test", svcs.len() * 25),
            ("load-test", if hot { call_sites * 4 + loop_depth * 10 } else { 0 }),
            ("smoke-test", 8 + if callers == 0 { 20 } else { 0 }),
        ];
        let top = scores.iter().map(|(_, v)| *v).max().unwrap_or(0).max(1);
        let mut ranked: Vec<(&str, usize)> =
            scores.into_iter().filter(|(_, v)| *v > 0).collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        let kinds: Vec<&str> = ranked
            .iter()
            // a secondary kind has to be within reach of the primary to be worth naming
            .filter(|(_, v)| *v * 5 >= top * 2)
            .map(|(k, _)| *k)
            .collect();

        // the measurements behind whichever kinds were picked
        if loop_depth >= 2 {
            note("loop depth", loop_depth, format!("{loop_depth} nested loop levels"));
        }
        if m.recursive {
            note("recursion", d, format!("recursive, over a chain {d} deep"));
        }
        if !svcs.is_empty() {
            note("cross-service callers", svcs.len(), format!("called from {}", svcs.join(", ")));
        }
        if call_outs >= 3 || d >= 3 {
            note("call depth", d, format!("{call_outs} direct call-out(s), chain {d} deep"));
        }
        if hot {
            note("hot spot", call_sites,
                 format!("{call_sites} call sites from {callers} caller(s), and it loops or acquires resources"));
        }
        if callers == 0 {
            note("entry point", 0, "nothing in the map calls it".into());
        }
        if cx >= 10 {
            note("complexity", cx, format!("{cx} decision points ({} branches, {} loops)", m.branches, m.loops.len()));
        }

        let mut semantics: Vec<String> = Vec::new();
        let ret = f.ret.clone().unwrap_or_default();
        if ret.contains("Result") || ret.contains("error") || ret.contains("Error") {
            semantics.push("returns a fallible type - cover the error path, not just the happy one".into());
        }
        if ret.contains("Option") || ret.contains("null") || ret.contains("undefined") {
            semantics.push("can return nothing - assert the empty case".into());
        }
        if !m.resources.is_empty() {
            semantics.push(format!(
                "acquires {} resource(s) - assert they are released on both the success and failure path",
                m.resources.iter().filter(|r| r.acquire).count()
            ));
        }
        if !lang.is_typed() {
            semantics.push(format!(
                "{} has no compiler-checked signature, so a contract test is the only thing pinning the shape of its arguments",
                lang.as_str()
            ));
        } else if !f.param_types.is_empty() {
            semantics.push(format!(
                "typed signature ({}) - the compiler covers shape, so assert behaviour instead",
                f.param_types.join(", ")
            ));
        }
        if f.owner.is_some() {
            semantics.push("a method - construct its receiver in a fixture rather than calling it free".into());
        }

        let downstream: Vec<&str> = g.out[i].iter().take(4).map(|&c| g.name(c)).collect();
        let upstream: Vec<&str> = g.into[i].iter().take(4).map(|&c| g.name(c)).collect();
        let primary = *kinds.first().unwrap_or(&"smoke-test");
        let suggest = match primary {
            "load-test" => format!(
                "Drive `{}` at volume: {call_sites} call sites across {callers} caller(s), and it does real work per call.",
                f.name),
            "perf-test" => format!(
                "Benchmark `{}` across input sizes - {} nested loop level(s){}. Assert the growth curve, not a wall-clock number.",
                f.name, loop_depth,
                if m.recursive { ", and it recurses" } else { "" }),
            "contract-test" => format!(
                "Pin what `{}` promises: {} depend{} on it{}.",
                f.name,
                { let mut v = cross_callers.clone(); v.sort_unstable(); v.dedup(); v.join(", ") },
                // agree with the number of distinct services, not call sites
                if svcs.len() == 1 { "s" } else { "" },
                if upstream.is_empty() { String::new() } else { format!(" (via {})", upstream.join(", ")) }),
            "integration-test" => format!(
                "Exercise `{}` with its collaborators live{} - a {}-deep chain runs underneath it.",
                f.name,
                if downstream.is_empty() { String::new() } else { format!(" ({})", downstream.join(", ")) },
                d),
            _ => format!(
                "Call `{}` once with representative input and assert it completes - nothing covers it today.",
                f.name),
        };

        let mut score = cx * 3 + loop_depth * 8 + d * 4 + call_sites * 2 + call_outs * 3
            + cross_callers.len() * 10;
        if !covered {
            score += 40; // an untested function is the gap being looked for
        }
        if m.recursive {
            score += 6;
        }
        Some((
            score,
            pinned,
            json!({
                // stable handle: `test_triggers` cites these instead of
                // restating the recommendation
                "id": target_id(&g.file(i), &f.name),
                "function": f.name,
                "file": g.file(i),
                "line": f.line,
                "language": lang.as_str(),
                "service": own,
                "kind": primary,
                "also": kinds.iter().skip(1).collect::<Vec<_>>(),
                "priority": score,
                "covered": covered,
                "covered_by": covered_by,
                "covered_by_sites": covered_by_sites,
                "suggest": suggest,
                "why": why,
                "semantics": semantics,
                "signals": {
                    "complexity": cx,
                    "call_depth": d,
                    "loop_depth": loop_depth,
                    "call_sites": call_sites,
                    "call_outs": call_outs,
                    "callers": callers,
                    "lines": m.body_lines,
                    "recursive": m.recursive,
                },
            }),
        ))
    })
    .into_iter()
    .flatten()
    .collect();

    targets.sort_by(|a, b| b.0.cmp(&a.0));
    let total = targets.len();
    let uncovered = targets
        .iter()
        .filter(|(_, _, v)| v["covered"] == false)
        .count();
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    for (_, _, v) in &targets {
        *by_kind
            .entry(v["kind"].as_str().unwrap_or("").to_string())
            .or_default() += 1;
    }
    let truncated = total > MAX_TARGETS;
    // rank order decides the cut, but a pinned row is kept wherever it landed
    let mut kept = 0usize;
    let rows: Vec<Value> = targets
        .into_iter()
        .filter(|(_, pinned, _)| {
            if *pinned {
                return true;
            }
            kept += 1;
            kept <= MAX_TARGETS
        })
        .map(|(_, _, v)| v)
        .collect();

    json!({
        "targets": rows,
        "truncated": truncated,
        "summary": {"functions": total, "untested": uncovered, "by_kind": by_kind},
        "rubric": test_kind_rubric(),
        "note": "Ranked by structural risk, then by whether any test reaches the function. \
                 `covered` means a test calls *this definition* - matched through its receiver \
                 type, its file, an import or a qualifier, with the evidence named per row in \
                 `covered_by_sites`. It does not mean the behaviour is asserted, and not that \
                 the recommended *kind* of test exists.",
    })
}

// One representation per fact: a recommendation is written once, in
// `test_targets`, and referred to everywhere else by this handle.
pub(super) fn target_id(file: &str, function: &str) -> String {
    format!("{file}::{function}")
}
