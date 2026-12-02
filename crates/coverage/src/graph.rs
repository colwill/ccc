use crate::contracts::ContractIndex;
use crate::coverage::{self, narrow, CoverageIndex, DefId, TestRef, MAX_TESTED_BY};
use crate::extract::TOP_LEVEL;
use crate::languages::Language;
use crate::model::{FileCache, Func, FuncMetrics};
use crate::par;
use std::collections::{BTreeMap, BTreeSet};

// How many callers up a test may sit and still be said to reach a function. Past this the link stops
// meaning much: a test eight calls away exercises the function only incidentally.
pub const MAX_HOPS: usize = 8;

// one function definition, addressed by (file, index into that file's funcs).
// An index one past the end of that slice addresses the file's module scope
// instead - see `Graph::module_frames`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct NodeId(pub usize, pub usize);

// The nearest tests that reach a function through its callers
#[derive(Debug)]
pub struct Reaching {
    // calls between the function and the nearest one a test calls: 0 when a test calls it directly
    pub hops: usize,
    // the functions at that distance that tests call, as graph positions
    pub via: Vec<usize>,
    // the tests that call them, strongest evidence first, capped at `MAX_TESTED_BY`
    pub tests: Vec<TestRef>,
}

pub struct Graph<'a> {
    pub caches: &'a [FileCache],
    pub nodes: Vec<NodeId>,
    // each node's position in `nodes`
    index: BTreeMap<NodeId, usize>,
    // synthetic frames for code that runs at a file's top level
    module_frames: BTreeMap<usize, Func>,
    // adjacency over positions in `nodes`
    pub out: Vec<BTreeSet<usize>>,
    pub into: Vec<BTreeSet<usize>>,
    // call sites counted per target, so a function called twice from one place
    // still ranks above one called once
    pub call_sites: Vec<usize>,
}

impl<'a> Graph<'a> {
    pub fn name(&self, i: usize) -> &str {
        &self.func(i).name
    }
    pub fn file(&self, i: usize) -> String {
        crate::paths::path_str(&self.caches[self.nodes[i].0].rel_path)
    }
    pub fn func(&self, i: usize) -> &Func {
        let NodeId(f, k) = self.nodes[i];
        self.caches[f].funcs.get(k).unwrap_or_else(|| &self.module_frames[&f])
    }
    pub fn lang(&self, i: usize) -> Language {
        self.caches[self.nodes[i].0].language
    }
    pub fn node_file(&self, i: usize) -> usize {
        self.nodes[i].0
    }
    // the definition this node addresses, as `coverage` keys them. A module frame's index is past
    // the end of its file's `funcs`, so it matches nothing - nothing covers a file's top level.
    pub fn node_def(&self, i: usize) -> DefId {
        let NodeId(f, k) = self.nodes[i];
        (f, k)
    }
    // where a definition sits in `nodes`
    pub fn position(&self, def: DefId) -> Option<usize> {
        self.index.get(&NodeId(def.0, def.1)).copied()
    }
    // The nearest tests that reach `def`: the tests covering it, else those covering its callers, one call
    // further up at a time, at most `max_hops` up. A test is never walked through - what calls a test is
    // other tests - and `None` means nothing within reach is covered at all.
    pub fn tests_reaching(&self, cov: &CoverageIndex, def: DefId, max_hops: usize) -> Option<Reaching> {
        let start = self.position(def)?;
        let mut seen: BTreeSet<usize> = BTreeSet::from([start]);
        let mut level = vec![start];
        for hops in 0..=max_hops {
            let via: Vec<usize> = level.iter().copied().filter(|&i| cov.is_covered(self.node_def(i))).collect();
            if !via.is_empty() {
                let mut tests: Vec<TestRef> = Vec::new();
                for &i in &via {
                    for r in cov.tested_by(self.node_def(i)) {
                        if !tests.iter().any(|t| t.site == r.site) {
                            tests.push(r);
                        }
                    }
                }
                tests.sort_by(|x, y| (x.evidence, &x.site.file, &x.site.name).cmp(&(y.evidence, &y.site.file, &y.site.name)));
                tests.truncate(MAX_TESTED_BY);
                return Some(Reaching { hops, via, tests });
            }
            let mut next = Vec::new();
            for &i in &level {
                for &caller in &self.into[i] {
                    if !self.is_test(caller) && seen.insert(caller) {
                        next.push(caller);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        None
    }
    // nothing but itself calls this: an entry point
    pub fn is_root(&self, i: usize) -> bool {
        self.into[i].iter().all(|&c| c == i)
    }
    pub fn is_test(&self, i: usize) -> bool {
        let f = self.func(i);
        crate::conventions::is_test_code(&self.file(i), f.test_ctx, &f.name)
    }
    // a file's module scope rather than a function someone defined
    pub fn is_module(&self, i: usize) -> bool {
        let NodeId(f, k) = self.nodes[i];
        k >= self.caches[f].funcs.len()
    }
}

// Resolve calls to definitions: same-file via the extractor's `refs`, cross-file by qualifier or import.
// A call with no evidence, or evidence for more than one target, gets no edge: absent beats wrong.
pub fn build_graph<'a>(caches: &'a [FileCache], contracts: &ContractIndex) -> Graph<'a> {
    build_graph_over(caches, contracts, &coverage::Reach::of(caches, &[]))
}

// `build_graph` through the qualifier and import tables coverage resolves through too
pub fn build_graph_over<'a>(
    caches: &'a [FileCache],
    contracts: &ContractIndex,
    reach: &coverage::Reach,
) -> Graph<'a> {
    let mut nodes = Vec::new();
    // (file, name) -> every node with that name, in definition order. A name
    // is not unique within a file: overloads share one, and so does an
    // interface method and the class method implementing it.
    let mut by_file_name: BTreeMap<(usize, &str), Vec<usize>> = BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();

    for (fi, c) in caches.iter().enumerate() {
        for (ki, f) in c.funcs.iter().enumerate() {
            let pos = nodes.len();
            nodes.push(NodeId(fi, ki));
            by_file_name.entry((fi, f.name.as_str())).or_default().push(pos);
            by_name.entry(f.name.as_str()).or_default().push(pos);
        }
    }

    // One frame per file that calls anything from its top level
    let mut module_frames: BTreeMap<usize, Func> = BTreeMap::new();
    for (fi, c) in caches.iter().enumerate() {
        if !c.calls.iter().any(|call| call.caller == TOP_LEVEL) {
            continue;
        }
        by_file_name.insert((fi, TOP_LEVEL), vec![nodes.len()]);
        nodes.push(NodeId(fi, c.funcs.len()));
        module_frames.insert(
            fi,
            Func {
                line: 1,
                col: 1,
                name: TOP_LEVEL.to_string(),
                ret: None,
                comment: None,
                start_line: 1,
                head_line: 1,
                end_line: c.lines,
                test_ctx: false,
                owner: None,
                param_types: Vec::new(),
                // nobody wrote this frame, so it carries no measurements of its
                // own; the calls it makes are the whole of what it contributes
                metrics: FuncMetrics::default(),
            },
        );
    }

    let n = nodes.len();
    let index: BTreeMap<NodeId, usize> = nodes.iter().copied().enumerate().map(|(p, id)| (id, p)).collect();
    let mut g = Graph {
        caches,
        nodes,
        index,
        module_frames,
        out: vec![BTreeSet::new(); n],
        into: vec![BTreeSet::new(); n],
        call_sites: vec![0; n],
    };

    // What a qualifier can name, and what each file imports from where. Built
    // in `coverage` and shared with it, so a qualifier means the same thing to
    // the call graph and to the coverage relation derived beside it.
    let (aliases, imported) = (&reach.aliases, &reach.imported);
    // (owning type, method) -> nodes, for receiver-typed calls
    let mut by_owner: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (pos, NodeId(fi, ki)) in g.nodes.iter().copied().enumerate() {
        // module frames are past the end of `funcs` and own no method
        let Some(f) = caches[fi].funcs.get(ki) else { continue };
        if let Some(owner) = f.owner.as_deref() {
            by_owner.entry((owner, f.name.as_str())).or_default().push(pos);
        }
    }

    // Which definition of `name` in file `fi` a call on `line` belongs to.
    // With one candidate this is the old behaviour; with several - an overload
    // set, or an interface method beside the class method implementing it -
    // taking the first would credit the wrong one, so the innermost definition
    // whose body actually spans the call wins.
    let owner_of = |fi: usize, name: &str, line: usize| -> Option<usize> {
        let cands = by_file_name.get(&(fi, name))?;
        if let [only] = cands[..] {
            return Some(only);
        }
        let spans = |&p: &usize| -> Option<(usize, usize)> {
            let NodeId(f, k) = g.nodes[p];
            let d = caches[f].funcs.get(k)?;
            Some((d.start_line, d.end_line))
        };
        cands
            .iter()
            .filter(|p| spans(p).is_some_and(|(s, e)| s <= line && line <= e))
            .max_by_key(|p| spans(p).map(|(s, _)| s))
            .copied()
            .or_else(|| cands.first().copied())
    };

    // same-file edges, already resolved by the extractor
    for (fi, c) in caches.iter().enumerate() {
        for r in &c.refs {
            let (Some(from), Some(to)) = (
                owner_of(fi, r.caller.as_str(), r.call_line),
                by_file_name.get(&(fi, r.target_name.as_str())).and_then(|v| v.first().copied()),
            ) else {
                continue;
            };
            g.out[from].insert(to);
            g.into[to].insert(from);
            g.call_sites[to] += 1;
        }
    }

    // cross-file edges, with evidence - resolved per file at once, then added in file and call order so counts hold
    let cross: Vec<Vec<(usize, usize, bool)>> = par::map(caches.len(), |a| {
        let mut edges = Vec::new();
        for call in &caches[a].calls {
            let Some(from) = owner_of(a, call.caller.as_str(), call.line) else {
                continue;
            };
            let candidates = by_name.get(call.name.as_str());
            // a receiver bound to a call's result is typed by what that call returns
            let recv = call.recv_type.as_deref().and_then(|r| reach.receiver(a, r));
            if recv.is_none() && by_file_name.contains_key(&(a, call.name.as_str())) {
                continue; // resolved locally by the refs pass
            }
            let qual: Vec<&str> = call
                .qualifier
                .as_deref()
                .map(|q| {
                    q.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            // The receiver's declared type addresses the method exactly, which
            // beats any name-based guess. Same-file targets count too: the
            // `refs` pass resolves plain calls, but `local.method()` needs the
            // local's type to know which method it means.
            if let Some(ty) = recv {
                if let Some([to]) = by_owner.get(&(ty, call.name.as_str())).map(|v| &v[..]) {
                    if *to != from {
                        edges.push((from, *to, true));
                    }
                    continue;
                }
            }
            let Some(candidates) = candidates else { continue };
            let imports_name = imported[a].get(call.name.as_str());
            // `my_crate::parse()` / `crate::parse()`: what the crate's root defines or re-exports
            let krate = call.qualifier.as_deref().and_then(|q| reach.crates.named(a, q));
            let surface = krate.map(|k| reach.crate_surface(k, call.name.as_str())).unwrap_or_default();
            let mut evidenced: Vec<usize> = candidates
                .iter()
                .copied()
                .filter(|&to| {
                    let b = g.nodes[to].0;
                    if b == a {
                        return false;
                    }
                    let by_qualifier = qual.iter().any(|q| aliases[b].contains(*q));
                    let by_import = imports_name.is_some_and(|s| s.contains(&b));
                    by_qualifier || by_import || surface.contains(&b)
                })
                .collect();
            // a path that names a crate settles which of two same-named modules it means
            if let Some(k) = krate {
                narrow(&mut evidenced, |&to| reach.crates.holds(k, g.nodes[to].0));
            }
            if let [to] = evidenced[..] {
                edges.push((from, to, false));
            }
        }
        edges
    });
    for (from, to, typed) in cross.into_iter().flatten() {
        // a typed call counts once per caller, an evidenced one at every site
        if g.out[from].insert(to) || !typed {
            g.into[to].insert(from);
            g.call_sites[to] += 1;
        }
    }

    // rpc edges, the only ones allowed to cross languages: a call through a
    // generated stub reaches the rpc in the schema, and the schema reaches
    // each handler. With the schema outside the project the call reaches the
    // handlers directly.
    let pos_of = g.index.clone();
    let node = |(f, k): (usize, usize)| pos_of.get(&NodeId(f, k)).copied();
    for link in &contracts.callers {
        let call = &caches[link.file].calls[link.call];
        let Some(from) = owner_of(link.file, call.caller.as_str(), call.line) else {
            continue;
        };
        let targets: Vec<(usize, usize)> = match contracts.contracts[link.contract].def {
            Some(def) => vec![def],
            None => contracts.handlers_of(link.contract).map(|h| h.def).collect(),
        };
        for to in targets.into_iter().filter_map(node) {
            if from != to && g.out[from].insert(to) {
                g.into[to].insert(from);
                g.call_sites[to] += 1;
            }
        }
    }
    for h in &contracts.handlers {
        let (Some(from), Some(to)) = (contracts.contracts[h.contract].def.and_then(node), node(h.def))
        else {
            continue;
        };
        if g.out[from].insert(to) {
            g.into[to].insert(from);
            g.call_sites[to] += 1;
        }
    }
    g
}
