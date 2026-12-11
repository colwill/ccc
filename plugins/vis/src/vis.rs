use crate::contracts::ContractIndex;
use crate::edit;
use crate::insights;
use crate::languages::Language;
use crate::model::{FileCache, Func};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

mod flow;
mod levels;
mod page;
mod parts;
mod timeline;
#[cfg(test)]
mod tests;

use levels::{component_edges, components, container_edges, containers, system};
pub use page::page;
pub use parts::{split, Part};
pub use timeline::{event, look, touched, Event, Focus, Touched};

pub const SCHEMA: &str = "ccc-vis/v1";

// files no service glob claims still need a box to sit in
const UNASSIGNED: &str = "(unassigned)";
// symbols named on one edge, and call sites kept for its detail panel
const EDGE_SYMBOLS: usize = 8;
const EDGE_SITES: usize = 12;
// stand-ins for functions outside a component, so a hub file called from
// everywhere cannot drown its own code view
const MAX_PROXIES: usize = 120;
// callers listed on a flow's entry node
const MAX_CALLERS: usize = 16;
// a generated thousand-line function must not become an unbounded graph
const MAX_STEPS: usize = 600;
// flow constructs nested deeper than this are cut, and so is a syntax tree
// deeper than `MAX_TREE_DEPTH`, which only generated code reaches
const MAX_NESTING: usize = 32;
const MAX_TREE_DEPTH: usize = 400;
// characters kept from text read off the source
const LABEL_CHARS: usize = 56;
const ARG_CHARS: usize = 28;
const MAX_ARGS: usize = 6;
// what a timeline event carries of a step: files listed, and diff lines per file
const EVENT_FILES: usize = 60;
const EVENT_DIFF_LINES: usize = 400;
// the sites of a read tool's answer a look marks
const LOOK_SITES: usize = 60;

// one function in the call graph, copied out so the model owns its data
struct FnNode {
    file: String,
    name: String,
    owner: Option<String>,
    line: usize,
    start: usize,
    end: usize,
    ret: Option<String>,
    param_types: Vec<String>,
    params: usize,
    complexity: usize,
    score: u8,
    branches: usize,
    loops: usize,
    recursive: bool,
    test: bool,
    // a file's top-level code rather than a function someone wrote
    module: bool,
    // nothing else calls it
    entry: bool,
    doc: Option<String>,
    language: &'static str,
}

impl FnNode {
    // a function as the extractor read it from some text, outside any graph
    fn read(f: &Func, file: &str, lang: Language) -> FnNode {
        FnNode {
            file: file.to_string(),
            name: f.name.clone(),
            owner: f.owner.clone(),
            line: f.line,
            start: f.start_line,
            end: f.end_line,
            ret: f.ret.clone(),
            param_types: f.param_types.clone(),
            params: f.metrics.params,
            complexity: f.metrics.complexity(),
            score: f.metrics.complexity_score(),
            branches: f.metrics.branches,
            loops: f.metrics.loops.len(),
            recursive: f.metrics.recursive,
            test: f.test_ctx,
            module: false,
            entry: false,
            doc: f.comment.clone(),
            language: lang.as_str(),
        }
    }

    fn json(&self, id: usize) -> Value {
        json!({
            "id": id,
            "name": self.name,
            "owner": self.owner,
            "file": self.file,
            "line": self.line,
            "start": self.start,
            "end": self.end,
            "ret": self.ret,
            "params": self.params,
            "param_types": self.param_types,
            "complexity": self.complexity,
            "score": self.score,
            "branches": self.branches,
            "loops": self.loops,
            "recursive": self.recursive,
            "test": self.test,
            "module": self.module,
            "entry": self.entry,
            "doc": self.doc,
            "language": self.language,
        })
    }

    // enough to draw a stand-in and follow it
    fn brief(&self, id: usize) -> Value {
        json!({
            "id": id,
            "name": self.name,
            "owner": self.owner,
            "file": self.file,
            "line": self.line,
            "module": self.module,
        })
    }
}

// The visualiser's view of one map generation, built once and sliced per
// request: the overview whole, the code and flow levels on demand.
pub struct Model {
    // shared, so a timeline snapshot of this generation costs a pointer
    overview: Arc<Value>,
    funcs: Vec<FnNode>,
    // per function, what it calls and the line of the first call there, in
    // source order - the order a node's outputs are drawn in
    out: Vec<Vec<(usize, usize)>>,
    into: Vec<Vec<usize>>,
    // every mapped file, with the functions defined in it
    by_file: BTreeMap<String, Vec<usize>>,
    container_of: BTreeMap<String, String>,
}

impl Model {
    pub fn build(
        caches: &[FileCache],
        root: &Path,
        root_label: &str,
        generated: &str,
        contracts: &ContractIndex,
    ) -> Model {
        let g = insights::build_graph_at(root, caches, contracts);
        let ctx = insights::service_ctx(&g, root);
        let n = g.nodes.len();

        // where each call sits, so a function's outputs read in source order
        let mut sites: BTreeMap<(usize, &str, &str), Vec<usize>> = BTreeMap::new();
        for (fi, c) in caches.iter().enumerate() {
            for call in &c.calls {
                sites
                    .entry((fi, call.caller.as_str(), call.name.as_str()))
                    .or_default()
                    .push(call.line);
            }
        }
        let funcs: Vec<FnNode> = (0..n)
            .map(|i| {
                let f = g.func(i);
                FnNode {
                    file: g.file(i),
                    name: f.name.clone(),
                    owner: f.owner.clone(),
                    line: f.line,
                    start: f.start_line,
                    end: f.end_line,
                    ret: f.ret.clone(),
                    param_types: f.param_types.clone(),
                    params: f.metrics.params,
                    complexity: f.metrics.complexity(),
                    score: f.metrics.complexity_score(),
                    branches: f.metrics.branches,
                    loops: f.metrics.loops.len(),
                    recursive: f.metrics.recursive,
                    test: g.is_test(i),
                    module: g.is_module(i),
                    entry: g.is_root(i),
                    doc: f.comment.clone(),
                    language: g.lang(i).as_str(),
                }
            })
            .collect();
        let out: Vec<Vec<(usize, usize)>> = (0..n)
            .map(|i| {
                let f = g.func(i);
                let mut calls: Vec<(usize, usize)> = g.out[i]
                    .iter()
                    .filter(|&&t| t != i)
                    .map(|&t| {
                        let line = sites
                            .get(&(g.node_file(i), f.name.as_str(), g.name(t)))
                            .and_then(|ls| {
                                ls.iter()
                                    .copied()
                                    .filter(|&l| l >= f.start_line && l <= f.end_line)
                                    .min()
                            })
                            .unwrap_or(f.line);
                        (t, line)
                    })
                    .collect();
                calls.sort_by_key(|&(t, line)| (line, t));
                calls
            })
            .collect();
        let into: Vec<Vec<usize>> = (0..n)
            .map(|i| g.into[i].iter().copied().filter(|&c| c != i).collect())
            .collect();

        let paths: Vec<String> = caches.iter().map(|c| crate::paths::path_str(&c.rel_path)).collect();
        let container_of: Vec<String> = (0..caches.len())
            .map(|fi| {
                ctx.of_file
                    .get(fi)
                    .and_then(|v| v.first())
                    .cloned()
                    .unwrap_or_else(|| UNASSIGNED.to_string())
            })
            .collect();
        let mut by_file: BTreeMap<String, Vec<usize>> =
            paths.iter().map(|p| (p.clone(), Vec::new())).collect();
        for (i, f) in funcs.iter().enumerate() {
            if let Some(ids) = by_file.get_mut(&f.file) {
                ids.push(i);
            }
        }

        let overview = json!({
            "schema": SCHEMA,
            "root": root_label,
            // for `vscode://file/...` links; the page is served on loopback only
            "root_path": root.to_string_lossy().replace('\\', "/"),
            "generated": generated,
            "system": system(caches, &out, root_label, &ctx.source),
            "containers": containers(&g, &ctx, caches, &paths, &container_of),
            "container_edges": container_edges(&insights::services(&g, &ctx)),
            "components": components(caches, &paths, &container_of, &by_file, &funcs),
            "component_edges": component_edges(&g, &out, &paths),
            "note": "read off the syntax tree: an edge is a call the resolver found \
                     evidence for, a branch is a node in the tree - not a profile of \
                     what runs.",
        });
        Model {
            overview: Arc::new(overview),
            funcs,
            out,
            into,
            by_file,
            container_of: paths.into_iter().zip(container_of).collect(),
        }
    }

    // the system, container and component levels, drawn from the whole map
    pub fn overview(&self) -> &Value {
        &self.overview
    }

    // The code inside one component: every function defined in the file and the calls between them,
    // plus a stand-in for each outside function one of them calls or is called by.
    pub fn code(&self, caches: &[FileCache], file: &str) -> Result<Value, String> {
        let path = file.trim().trim_start_matches("./");
        let ids = self
            .by_file
            .get(path)
            .ok_or_else(|| format!("no file `{path}` in the map"))?;
        let cache = caches.iter().find(|c| crate::paths::path_str(&c.rel_path) == path);
        let mine: BTreeSet<usize> = ids.iter().copied().collect();
        // what this code calls is drawn first; its callers fill what is left
        let mut proxies: Vec<usize> = Vec::new();
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        for &i in ids {
            for &(t, _) in &self.out[i] {
                if !mine.contains(&t) && seen.insert(t) {
                    proxies.push(t);
                }
            }
        }
        for &i in ids {
            for &c in &self.into[i] {
                if !mine.contains(&c) && seen.insert(c) {
                    proxies.push(c);
                }
            }
        }
        let truncated = proxies.len() > MAX_PROXIES;
        proxies.truncate(MAX_PROXIES);
        let shown: BTreeSet<usize> = mine.iter().chain(proxies.iter()).copied().collect();

        let functions: Vec<Value> = ids
            .iter()
            .map(|&i| {
                let mut v = self.funcs[i].json(i);
                v["calls"] = json!(self.out[i]
                    .iter()
                    .filter(|(t, _)| shown.contains(t))
                    .map(|&(t, line)| json!({"to": t, "line": line}))
                    .collect::<Vec<_>>());
                v["callers"] = json!(self.into[i]
                    .iter()
                    .filter(|c| shown.contains(c))
                    .collect::<Vec<_>>());
                v["calls_total"] = json!(self.out[i].len());
                v["callers_total"] = json!(self.into[i].len());
                v
            })
            .collect();
        let proxies: Vec<Value> = proxies
            .iter()
            .map(|&p| {
                let f = &self.funcs[p];
                let mut v = f.brief(p);
                v["container"] = json!(self.container_of.get(&f.file));
                v["language"] = json!(f.language);
                v
            })
            .collect();
        Ok(json!({
            "schema": SCHEMA,
            "file": path,
            "language": cache.map(|c| c.language.as_str()),
            "container": self.container_of.get(path),
            "lines": cache.map(|c| c.lines),
            "functions": functions,
            "types": cache
                .map(|c| {
                    c.types
                        .iter()
                        .map(|t| json!({"name": t.name, "kind": t.kind, "line": t.line}))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            "proxies": proxies,
            "proxies_truncated": truncated,
        }))
    }

    // One side of an edit step at its level, on that side's map: the one it started from for `before`,
    // the one it left (or would leave) for `after`; a function's logic comes from the step's own text.
    pub fn snapshot(
        &self,
        caches: &[FileCache],
        step: &edit::Activity,
        focus: &Focus,
        after: bool,
    ) -> Option<Arc<Value>> {
        match focus {
            Focus::Flow(t) => {
                let (_, start, end) = if after { t.after } else { t.before }?;
                let file = step.files.iter().find(|f| f.path == t.file)?;
                let src = if after { file.after.as_deref() } else { file.before.as_deref() }?;
                self.flow_text(caches, &t.file, src, &t.name, t.owner.as_deref(), (start, end))
                    .ok()
                    .map(Arc::new)
            }
            Focus::Code(file) => self.code(caches, file).ok().map(Arc::new),
            Focus::Overview => Some(Arc::clone(&self.overview)),
            Focus::Nowhere => None,
        }
    }
}
