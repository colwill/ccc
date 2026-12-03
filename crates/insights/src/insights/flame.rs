use super::{Graph, ServiceCtx, FLAME_DEPTH};
use serde_json::{json, Value};
use std::collections::BTreeSet;

// Expand the call graph into a flame tree, each node's `value` its own weight plus its children's.
// Static, not a profile: `value` counts reachable call sites, not time; recursion is cut at the repeat.
pub(super) fn flame(
    g: &Graph,
    ctx: &ServiceCtx,
    roots: &[usize],
    budget: &mut usize,
) -> (Vec<Value>, bool) {
    let mut truncated = false;
    let mut out = Vec::new();
    for &r in roots {
        if *budget == 0 {
            truncated = true;
            break;
        }
        let mut path = BTreeSet::new();
        let (node, cut) = flame_node(g, ctx, r, 0, None, &mut path, budget);
        truncated |= cut;
        out.push(node);
    }
    (out, truncated)
}

fn flame_node(
    g: &Graph,
    ctx: &ServiceCtx,
    i: usize,
    depth: usize,
    parent_service: Option<&str>,
    path: &mut BTreeSet<usize>,
    budget: &mut usize,
) -> (Value, bool) {
    *budget = budget.saturating_sub(1);
    let mut truncated = false;
    let recursive = !path.insert(i);
    let mut children = Vec::new();
    let mut value = 1usize;
    let service = ctx.of_node(g, i);

    if !recursive && depth < FLAME_DEPTH {
        for &c in &g.out[i] {
            if *budget == 0 {
                truncated = true;
                break;
            }
            let (child, cut) = flame_node(g, ctx, c, depth + 1, service, path, budget);
            truncated |= cut;
            value += child["value"].as_u64().unwrap_or(1) as usize;
            children.push(child);
        }
    } else if !g.out[i].is_empty() {
        truncated = true;
    }
    if !recursive {
        path.remove(&i);
    }

    // the call into this frame left the caller's service: the frame where a
    // change stops being local
    let crosses = match (parent_service, service) {
        (Some(p), Some(s)) => p != s,
        _ => false,
    };
    let f = g.func(i);
    (
        json!({
            "name": g.name(i),
            "file": g.file(i),
            "line": f.line,
            "value": value,
            "self": 1,
            "lines": f.metrics.body_lines,
            "complexity": f.metrics.complexity(),
            "recursive": recursive || f.metrics.recursive,
            "service": service,
            "crosses": crosses,
            "children": children,
        }),
        truncated,
    )
}
