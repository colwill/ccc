use super::{Graph, TOP_N};
use crate::par;
use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};

// Longest acyclic call chains, deepest first. "Hot" is structural - where a change ripples furthest -
// not an execution frequency: nothing is measured at runtime.
pub(super) fn deepest_chains(g: &Graph, roots: &[usize]) -> Vec<Value> {
    // each root's walk has its own budget and reads the graph alone - all walked at once, kept in root order
    let mut chains: Vec<(usize, usize, Vec<usize>)> = par::map(roots.len(), |k| {
        let mut best = Vec::new();
        let mut path = Vec::new();
        let mut on_path = BTreeSet::new();
        longest(g, roots[k], &mut path, &mut on_path, &mut best, &mut 20_000);
        (best.len() > 1).then(|| {
            let weight = best.iter().map(|&i| g.call_sites[i]).sum();
            (best.len(), weight, best)
        })
    })
    .into_iter()
    .flatten()
    .collect();
    chains.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    chains.truncate(TOP_N);
    chains
        .into_iter()
        .map(|(depth, weight, nodes)| {
            json!({
                "depth": depth,
                "call_sites": weight,
                "chain": nodes.iter().map(|&i| json!({
                    "name": g.name(i),
                    "file": g.file(i),
                    "line": g.func(i).line,
                    "complexity": g.func(i).metrics.complexity(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn longest(
    g: &Graph,
    i: usize,
    path: &mut Vec<usize>,
    on_path: &mut BTreeSet<usize>,
    best: &mut Vec<usize>,
    steps: &mut usize,
) {
    if *steps == 0 {
        return;
    }
    *steps -= 1;
    if !on_path.insert(i) {
        return; // cycle
    }
    path.push(i);
    if path.len() > best.len() {
        *best = path.clone();
    }
    for &c in &g.out[i] {
        longest(g, c, path, on_path, best, steps);
    }
    path.pop();
    on_path.remove(&i);
}

// Strongly connected components larger than one node: mutual recursion, which
// is where static call trees stop being trees.
pub(super) fn cycles(g: &Graph) -> Vec<Value> {
    let n = g.nodes.len();
    let mut order = Vec::new();
    let mut seen = vec![false; n];
    for s in 0..n {
        if seen[s] {
            continue;
        }
        // iterative post-order so deep graphs cannot blow the stack
        let mut stack = vec![(s, false)];
        while let Some((v, expanded)) = stack.pop() {
            if expanded {
                order.push(v);
                continue;
            }
            if seen[v] {
                continue;
            }
            seen[v] = true;
            stack.push((v, true));
            for &c in &g.out[v] {
                if !seen[c] {
                    stack.push((c, false));
                }
            }
        }
    }
    let mut comp = vec![usize::MAX; n];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for &s in order.iter().rev() {
        if comp[s] != usize::MAX {
            continue;
        }
        let id = groups.len();
        let mut group = Vec::new();
        let mut queue = VecDeque::from([s]);
        comp[s] = id;
        while let Some(v) = queue.pop_front() {
            group.push(v);
            for &p in &g.into[v] {
                if comp[p] == usize::MAX {
                    comp[p] = id;
                    queue.push_back(p);
                }
            }
        }
        groups.push(group);
    }
    let mut out: Vec<Value> = groups
        .into_iter()
        .filter(|grp| grp.len() > 1)
        .map(|grp| {
            json!({
                "size": grp.len(),
                "members": grp.iter().take(12).map(|&i| json!({
                    "name": g.name(i), "file": g.file(i), "line": g.func(i).line,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    out.sort_by_key(|v| std::cmp::Reverse(v["size"].as_u64().unwrap_or(0)));
    out.truncate(TOP_N);
    out
}
