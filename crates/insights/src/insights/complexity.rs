use super::targets::target_id;
use super::{Graph, ServiceCtx, MAX_COMPLEXITY_ROWS};
use serde_json::{json, Value};

// Every function the map holds, with its complexity band and its arity, ranked by complexity.
// Unlike `hot.most_complex` it is the whole set for a reader to filter, so a biting cap keeps the worst end.
pub(super) fn complexity_table(g: &Graph, ctx: &ServiceCtx) -> Value {
    // ranked first with a stable sort, so equals keep map order - only the rows the cap keeps are built
    let mut ranked: Vec<(usize, usize)> = (0..g.nodes.len())
        // a file's top level is a frame, not a function anyone wrote
        .filter(|&i| !g.is_module(i))
        .map(|i| (g.func(i).metrics.complexity(), i))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0));
    let total = ranked.len();
    let truncated = total > MAX_COMPLEXITY_ROWS;
    let rows: Vec<Value> = ranked
        .into_iter()
        .take(MAX_COMPLEXITY_ROWS)
        .map(|(cx, i)| {
            let f = g.func(i);
            json!({
                "id": target_id(&g.file(i), &f.name),
                "function": f.name,
                "file": g.file(i),
                "line": f.line,
                "language": g.lang(i).as_str(),
                "service": ctx.of_node(g, i),
                "complexity": cx,
                "score": f.metrics.complexity_score(),
                // Clean Code's names for arity, because "how many arguments"
                // is the other axis people scan a function list along
                "params": f.metrics.params,
                "arity": arity(f.metrics.params),
                "loop_depth": f.metrics.max_loop_depth(),
                "lines": f.metrics.body_lines,
                "recursive": f.metrics.recursive,
                // a test's own complexity is real, but it is not code anyone
                // ships - the panel defaults to hiding these
                "test": g.is_test(i),
            })
        })
        .collect();
    json!({
        "functions": rows,
        "total": total,
        "truncated": truncated,
        "note": "`complexity` is cyclomatic-style: one path, plus one per decision point and \
                 loop. `score` bands it onto 1-10 for display. `arity` is the parameter count \
                 named the way Clean Code names it.",
    })
}

// Parameter count as a name. Beyond three the distinctions stop being useful -
// what matters is that it is too many - so they all read as variadic.
fn arity(params: usize) -> &'static str {
    match params {
        0 => "niladic",
        1 => "monadic",
        2 => "dyadic",
        _ => "variadic",
    }
}
