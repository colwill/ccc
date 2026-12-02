use super::{Graph, MAX_EDGE_SITES};
use crate::changes::{self, ChangesConfig};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// Roll the file-level call graph up into the service map `changes` already
// understands. With no `.ccc/map.json` the top-level directories stand in, so
// the tab is useful before anyone has configured anything.
// Which service each file belongs to, plus the declared dependency map. Built
// once and shared: the flame view needs it to mark service boundaries, and the
// service tab needs it to group files.
pub struct ServiceCtx {
    pub source: String,
    pub map: BTreeMap<String, Vec<String>>,
    // declared relationships from `map.json`, service to service
    pub relatives: BTreeMap<String, Vec<String>>,
    // per cache index, the services that own that file
    pub of_file: Vec<Vec<String>>,
    // the grouping degenerated to one unit per file, so "service" means
    // "module" here - not a boundary worth fanning a flame graph out over
    pub per_file: bool,
}

impl ServiceCtx {
    // the service owning a graph node, if exactly one does
    pub fn of_node(&self, g: &Graph, i: usize) -> Option<&str> {
        self.of_file
            .get(g.node_file(i))
            .and_then(|v| v.first())
            .map(|s| s.as_str())
    }
}

pub fn service_ctx(g: &Graph, root: &Path) -> ServiceCtx {
    let cfg = ChangesConfig::load(root).unwrap_or_default();
    let paths: Vec<String> = g.caches.iter().map(|c| crate::paths::path_str(&c.rel_path)).collect();
    let (mut map, mut source) = if cfg.services.is_empty() {
        (BTreeMap::new(), "top-level directories (no .ccc/map.json)")
    } else {
        (cfg.services.clone(), ".ccc/map.json")
    };
    // Without a config, group by the widest directory level that actually
    // splits the tree. A single-crate repo would otherwise collapse into one
    // box, which shows nothing; falling through to per-module gives the reader
    // the internal structure instead.
    if map.is_empty() {
        for depth in [1usize, 2] {
            map.clear();
            for rel in &paths {
                let segs: Vec<&str> = rel.split('/').collect();
                let (name, glob) = if segs.len() > depth {
                    let prefix = segs[..depth].join("/");
                    (prefix.clone(), format!("{prefix}/**"))
                } else {
                    ("root".to_string(), "*".to_string())
                };
                map.entry(name).or_insert_with(|| vec![glob]);
            }
            if map.len() > 1 {
                source = if depth == 1 {
                    "top-level directories (no .ccc/map.json)"
                } else {
                    "second-level directories (no .ccc/map.json)"
                };
                break;
            }
        }
        if map.len() < 2 {
            // flat single-directory project: each file is its own unit
            map.clear();
            for rel in &paths {
                map.insert(rel.clone(), vec![rel.clone()]);
            }
            source = "one unit per file (no .ccc/map.json, and the tree has no sub-directories to group by)";
        }
    }
    let of_file: Vec<Vec<String>> = match changes::build_matchers(&map) {
        Ok(matchers) => g
            .caches
            .iter()
            .map(|c| changes::assign(&matchers, &crate::paths::path_str(&c.rel_path)))
            .collect(),
        Err(_) => vec![Vec::new(); g.caches.len()],
    };

    ServiceCtx {
        per_file: source.starts_with("one unit per file"),
        source: source.to_string(),
        map,
        relatives: cfg.relatives,
        of_file,
    }
}

// Roll the file-level call graph up into the service map.
pub fn services(g: &Graph, ctx: &ServiceCtx) -> Value {
    let (map, service_of) = (&ctx.map, &ctx.of_file);

    let mut files: BTreeMap<&String, Vec<String>> = BTreeMap::new();
    let mut funcs: BTreeMap<&String, usize> = BTreeMap::new();
    // files matching no glob: a hole in the service map, worth showing rather
    // than dropping (`changes` reports the same list as `unassigned_files`)
    let mut unassigned: Vec<String> = Vec::new();
    for (fi, c) in g.caches.iter().enumerate() {
        let rel = crate::paths::path_str(&c.rel_path);
        if service_of[fi].is_empty() {
            unassigned.push(rel);
            continue;
        }
        for s in &service_of[fi] {
            files.entry(s).or_default().push(rel.clone());
            *funcs.entry(s).or_default() += c.funcs.len();
        }
    }

    // service -> service edges. Each call across a service boundary is kept
    // with both ends, so the explorer can answer "what does gateway actually
    // invoke in billing".
    #[derive(Default)]
    struct EdgeSites {
        sites: Vec<Value>,
        symbols: BTreeSet<String>,
    }
    let mut edges: BTreeMap<(String, String), EdgeSites> = BTreeMap::new();
    for from in 0..g.nodes.len() {
        for &to in &g.out[from] {
            let (a, b) = (g.node_file(from), g.node_file(to));
            for sa in &service_of[a] {
                for sb in &service_of[b] {
                    if sa == sb {
                        continue;
                    }
                    let e = edges.entry((sa.clone(), sb.clone())).or_default();
                    if e.symbols.insert(g.name(to).to_string()) && e.sites.len() < MAX_EDGE_SITES {
                        e.sites.push(json!({
                            "symbol": g.name(to),
                            "target_file": g.file(to),
                            "target_line": g.func(to).line,
                            "caller": g.name(from),
                            "caller_file": g.file(from),
                            "caller_line": g.func(from).line,
                            // what the callee goes on to invoke, so a click can
                            // keep descending without another request
                            "calls_on": g.out[to]
                                .iter()
                                .take(12)
                                .map(|&n| json!({
                                    "name": g.name(n),
                                    "file": g.file(n),
                                    "line": g.func(n).line,
                                    "service": service_of
                                        .get(g.node_file(n))
                                        .and_then(|v| v.first())
                                        .cloned(),
                                }))
                                .collect::<Vec<_>>(),
                        }));
                    }
                }
            }
        }
    }
    // `deps` in map.json declares the links static analysis cannot see (HTTP,
    // RPC, queues). They are real edges of the service graph, so they belong in
    // the same list - flagged `declared` so a reader can tell them from the
    // ones that were detected, exactly as `changes` reports them.
    let mut declared: BTreeSet<(String, String)> = BTreeSet::new();
    for (from, tos) in &ctx.relatives {
        for to in tos {
            declared.insert((from.clone(), to.clone()));
            edges.entry((from.clone(), to.clone())).or_default();
        }
    }

    json!({
        "source": ctx.source,
        "declared_relatives": ctx.relatives,
        "services": map.keys().map(|s| json!({
            "name": s,
            "globs": map[s],
            "files": files.get(s).map(|v| v.len()).unwrap_or(0),
            "funcs": funcs.get(s).copied().unwrap_or(0),
            "paths": files.get(s).map(|v| v.iter().take(50).cloned().collect::<Vec<_>>()).unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "edges": edges.iter().map(|((a, b), e)| json!({
            "from": a, "to": b,
            "declared": declared.contains(&(a.clone(), b.clone())),
            // independent of `declared`: a declared dependency is still
            // resolved, so most declared edges are also detected
            "detected": !e.symbols.is_empty(),
            "symbols": e.symbols.iter().take(12).collect::<Vec<_>>(),
            "count": e.symbols.len(),
            // full detail for the explore view
            "sites": e.sites,
        })).collect::<Vec<_>>(),
        "unassigned_files": unassigned,
    })
}
