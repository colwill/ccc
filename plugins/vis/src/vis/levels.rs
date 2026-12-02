use super::{FnNode, EDGE_SITES, EDGE_SYMBOLS, UNASSIGNED};
use crate::insights;
use crate::model::FileCache;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// the whole system: what it holds, and in which languages
pub(super) fn system(caches: &[FileCache], out: &[Vec<(usize, usize)>], root_label: &str, grouping: &str) -> Value {
    let mut langs: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for c in caches {
        let e = langs.entry(c.language.as_str()).or_default();
        e.0 += 1;
        e.1 += c.lines;
    }
    let mut langs: Vec<(&str, (usize, usize))> = langs.into_iter().collect();
    langs.sort_by_key(|&(l, (_, lines))| (std::cmp::Reverse(lines), l));
    json!({
        "name": root_label,
        "files": caches.len(),
        "lines": caches.iter().map(|c| c.lines).sum::<usize>(),
        "functions": caches.iter().map(|c| c.funcs.len()).sum::<usize>(),
        "edges": out.iter().map(Vec::len).sum::<usize>(),
        "languages": langs
            .iter()
            .map(|(l, (files, lines))| json!({"language": l, "files": files, "lines": lines}))
            .collect::<Vec<_>>(),
        // how files were grouped into containers - map.json, or a fallback
        "grouping": grouping,
    })
}

// The services, each with the languages it is written in as its technology.
// A service whose globs match nothing is still listed: the config names it.
pub(super) fn containers(
    g: &insights::Graph,
    ctx: &insights::ServiceCtx,
    caches: &[FileCache],
    paths: &[String],
    container_of: &[String],
) -> Vec<Value> {
    #[derive(Default)]
    struct Tally<'a> {
        files: usize,
        lines: usize,
        funcs: usize,
        entries: usize,
        tests: usize,
        langs: BTreeMap<&'a str, usize>,
    }
    let mut tally: BTreeMap<&str, Tally> = BTreeMap::new();
    for (fi, c) in caches.iter().enumerate() {
        let t = tally.entry(container_of[fi].as_str()).or_default();
        t.files += 1;
        t.lines += c.lines;
        t.funcs += c.funcs.len();
        *t.langs.entry(c.language.as_str()).or_default() += 1;
        if crate::conventions::is_test_path(&paths[fi]) {
            t.tests += 1;
        }
    }
    for i in 0..g.nodes.len() {
        if g.is_root(i) && !g.is_test(i) && !g.is_module(i) {
            tally.entry(container_of[g.node_file(i)].as_str()).or_default().entries += 1;
        }
    }
    let mut names: Vec<&str> = ctx.map.keys().map(String::as_str).collect();
    if tally.contains_key(UNASSIGNED) {
        names.push(UNASSIGNED);
    }
    names
        .into_iter()
        .map(|name| {
            let t = tally.get(name);
            let mut langs: Vec<(&str, usize)> =
                t.map(|t| t.langs.iter().map(|(l, n)| (*l, *n)).collect()).unwrap_or_default();
            langs.sort_by_key(|&(l, n)| (std::cmp::Reverse(n), l));
            json!({
                "id": name,
                "name": name,
                "globs": ctx.map.get(name).cloned().unwrap_or_default(),
                "files": t.map_or(0, |t| t.files),
                "lines": t.map_or(0, |t| t.lines),
                "funcs": t.map_or(0, |t| t.funcs),
                "entries": t.map_or(0, |t| t.entries),
                "tests": t.map_or(0, |t| t.tests),
                "languages": langs
                    .iter()
                    .map(|(l, n)| json!({"language": l, "files": n}))
                    .collect::<Vec<_>>(),
            })
        })
        .collect()
}

// The service edges the insights pass already resolved - detected calls and
// declared relatives alike - trimmed for drawing.
pub(super) fn container_edges(services: &Value) -> Vec<Value> {
    services["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let sites: Vec<&Value> = e["sites"].as_array().into_iter().flatten().collect();
            json!({
                "from": e["from"],
                "to": e["to"],
                "count": e["count"],
                "symbols": e["symbols"].as_array().into_iter().flatten().take(EDGE_SYMBOLS).collect::<Vec<_>>(),
                "declared": e["declared"],
                "detected": e["detected"],
                "sites": sites
                    .iter()
                    .take(EDGE_SITES)
                    .map(|s| json!({
                        "symbol": s["symbol"],
                        "caller": s["caller"],
                        "caller_file": s["caller_file"],
                        "caller_line": s["caller_line"],
                        "target_file": s["target_file"],
                        "target_line": s["target_line"],
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect()
}

// every mapped file, as a component of the container that owns it
pub(super) fn components(
    caches: &[FileCache],
    paths: &[String],
    container_of: &[String],
    by_file: &BTreeMap<String, Vec<usize>>,
    funcs: &[FnNode],
) -> Vec<Value> {
    caches
        .iter()
        .enumerate()
        .map(|(fi, c)| {
            let path = &paths[fi];
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let ids = by_file.get(path).map(Vec::as_slice).unwrap_or_default();
            json!({
                "id": path,
                "container": container_of[fi],
                "dir": dir,
                "name": name,
                "language": c.language.as_str(),
                "lines": c.lines,
                "funcs": c.funcs.len(),
                "types": c.types.len(),
                "entries": ids
                    .iter()
                    .filter(|&&i| funcs[i].entry && !funcs[i].test && !funcs[i].module)
                    .count(),
                "max_complexity": ids.iter().map(|&i| funcs[i].complexity).max().unwrap_or(0),
                "test": crate::conventions::is_test_path(path),
                "withdrawn": c.withdrawn.len(),
            })
        })
        .collect()
}

// file-to-file edges, totalled from the function call graph
pub(super) fn component_edges(g: &insights::Graph, out: &[Vec<(usize, usize)>], paths: &[String]) -> Vec<Value> {
    let mut edges: BTreeMap<(usize, usize), (usize, BTreeSet<&str>)> = BTreeMap::new();
    for (i, calls) in out.iter().enumerate() {
        for &(t, _) in calls {
            let (a, b) = (g.node_file(i), g.node_file(t));
            if a == b {
                continue;
            }
            let e = edges.entry((a, b)).or_default();
            e.0 += 1;
            e.1.insert(g.name(t));
        }
    }
    edges
        .iter()
        .map(|((a, b), (count, symbols))| {
            json!({
                "from": paths[*a],
                "to": paths[*b],
                "count": count,
                "symbols": symbols.iter().take(EDGE_SYMBOLS).collect::<Vec<_>>(),
            })
        })
        .collect()
}
