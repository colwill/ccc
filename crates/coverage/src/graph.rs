use crate::contracts::ContractIndex;
use crate::coverage::{self, narrow, CoverageIndex, DefId, Receiver, TestRef, TestSite, Unattributed};
use crate::extract::TOP_LEVEL;
use crate::languages::Language;
use crate::model::{FileCache, Func, FuncMetrics};
use crate::par;
use crate::paths::module_segments;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

// How many callers up a test may sit and still be said to reach a function. Past this the link stops
// meaning much: a test eight calls away exercises the function only incidentally.
pub const MAX_HOPS: usize = 8;

// qualifiers naming the caller's own instance or type: `self.x()` is a call to the file's own `x`
const SELF_QUALIFIERS: &[&str] = &["self", "Self", "this", "cls"];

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
    // the tests that call them, strongest evidence first - all of them: a report showing them caps its copy
    pub tests: Vec<TestRef>,
}

// What may reach a function without a test being known to - see `Graph::uncertain_reaching`
#[derive(Debug, Default)]
pub struct Uncertain {
    // tests that may run it: their call answers to it among other definitions, or they reach it only through
    // a caller whose call to it does
    pub maybe: Vec<TestRef>,
    // test code that reaches it naming no test: a test file's top level, a helper no test is seen calling
    pub unattributed: Vec<Unattributed>,
}

pub struct Graph<'a> {
    pub caches: &'a [FileCache],
    pub nodes: Vec<NodeId>,
    // each node's position in `nodes`
    index: BTreeMap<NodeId, usize>,
    // synthetic frames for code that runs at a file's top level
    module_frames: BTreeMap<usize, Func>,
    // adjacency over positions in `nodes`: each call with evidence for exactly one definition
    pub out: Vec<BTreeSet<usize>>,
    pub into: Vec<BTreeSet<usize>>,
    // Callers whose call answers to this definition among others - an overload set, two same-named methods the
    // receiver cannot tell apart, a name two imported files define. Each may be the call's target and none is
    // known to be, so these are never walked as if they were calls: only to say what *may* be affected.
    pub maybe_into: Vec<BTreeSet<usize>>,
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
    // other tests - nor is a call that may reach some other definition, and `None` means nothing within reach
    // is covered at all. Uncapped: a report showing the tests caps its own copy.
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
    // Every function within `max_hops` callers of `starts`, with the fewest calls up to it - through the calls
    // known to reach their target, or through those that only may as well. A test is never walked through:
    // what it reaches through its helpers, the coverage relation already credits to it.
    pub fn callers_within(&self, starts: &[usize], max_hops: usize, maybe: bool) -> BTreeMap<usize, usize> {
        let mut dist: BTreeMap<usize, usize> = starts.iter().map(|&s| (s, 0)).collect();
        let mut queue: VecDeque<usize> = starts.iter().copied().collect();
        while let Some(v) = queue.pop_front() {
            let d = dist[&v];
            if d >= max_hops {
                continue;
            }
            let extra = maybe.then(|| &self.maybe_into[v]);
            for &caller in self.into[v].iter().chain(extra.into_iter().flatten()) {
                if self.is_test(caller) || dist.contains_key(&caller) {
                    continue;
                }
                dist.insert(caller, d + 1);
                queue.push_back(caller);
            }
        }
        dist
    }

    // What may reach `def` without a test being known to, within `max_hops` callers: the tests whose call
    // answers to it (or to a caller of it) among other definitions, the tests reaching it only through a
    // caller that may call it, and the test code that reaches it naming no test. A test that does reach it
    // by a known path is not listed - `tests_reaching` has it.
    pub fn uncertain_reaching(&self, cov: &CoverageIndex, def: DefId, max_hops: usize) -> Uncertain {
        let Some(start) = self.position(def) else { return Uncertain::default() };
        let sure = self.callers_within(&[start], max_hops, false);
        let all = self.callers_within(&[start], max_hops, true);
        let known: BTreeSet<TestSite> =
            sure.keys().flat_map(|&n| cov.tested_by(self.node_def(n))).map(|r| r.site).collect();
        let mut maybe: BTreeMap<TestSite, TestRef> = BTreeMap::new();
        let mut unattributed: BTreeSet<Unattributed> = BTreeSet::new();
        for &n in all.keys() {
            let d = self.node_def(n);
            unattributed.extend(cov.unattributed(d).iter().cloned());
            let only_maybe = if sure.contains_key(&n) { Vec::new() } else { cov.tested_by(d) };
            for r in cov.maybe(d).iter().cloned().chain(only_maybe) {
                if !known.contains(&r.site) {
                    maybe.entry(r.site.clone()).or_insert(r);
                }
            }
        }
        let mut maybe: Vec<TestRef> = maybe.into_values().collect();
        maybe.sort_by(|x, y| (x.evidence, &x.site.file, &x.site.name).cmp(&(y.evidence, &y.site.file, &y.site.name)));
        Uncertain { maybe, unattributed: unattributed.into_iter().collect() }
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
                test: false,
                visibility: Default::default(),
                owner: None,
                param_types: Vec::new(),
                // nobody wrote this frame, so it carries no measurements of its
                // own; the calls it makes are the whole of what it contributes
                metrics: FuncMetrics::default(),
                is_async: false,
                sig: None,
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
        maybe_into: vec![BTreeSet::new(); n],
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

    // Which definition of `name` in file `fi` a call on `line` belongs to: the
    // innermost one whose body spans the call. A caller is named by the scope
    // the call sits in, so no definition holding it means it is no definition
    // at all - a registered test callback - and the call has no caller here.
    let owner_of = |fi: usize, name: &str, line: usize| -> Option<usize> {
        let cands = by_file_name.get(&(fi, name))?;
        let spans = |&p: &usize| -> (usize, usize) {
            let NodeId(f, k) = g.nodes[p];
            // a module frame spans its whole file
            caches[f].funcs.get(k).map_or((1, usize::MAX), |d| (d.start_line, d.end_line))
        };
        cands
            .iter()
            .filter(|p| {
                let (s, e) = spans(p);
                s <= line && line <= e
            })
            .max_by_key(|p| spans(p).0)
            .copied()
    };
    // each definition by where its name sits, which is how the extractor addresses a call's target
    let at: BTreeMap<(usize, usize, usize), usize> = g
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(pos, &NodeId(fi, ki))| caches[fi].funcs.get(ki).map(|f| ((fi, f.line, f.col), pos)))
        .collect();

    // same-file edges, already resolved by the extractor - to the definition it names, and to each of the
    // ones it may mean when the file defines the name more than once
    for (fi, c) in caches.iter().enumerate() {
        for r in &c.refs {
            let (Some(from), Some(&to)) = (
                owner_of(fi, r.caller.as_str(), r.call_line),
                at.get(&(fi, r.target_line, r.target_col)),
            ) else {
                continue;
            };
            if r.ambiguous {
                if from != to {
                    g.maybe_into[to].insert(from);
                }
                continue;
            }
            g.out[from].insert(to);
            g.into[to].insert(from);
            g.call_sites[to] += 1;
        }
    }

    // cross-file edges, with evidence - resolved per file at once, then added in file and call order so counts hold
    let cross: Vec<Vec<(usize, usize, Link)>> = par::map(caches.len(), |a| {
        let mut edges = Vec::new();
        let family = caches[a].language.family();
        let typed = caches[a].language.is_typed();
        // a bare call reaches a free function: a method takes a receiver, except where a class's own methods
        // are in scope unqualified (C++, C#, Zig)
        let implicit_members = caches[a].language.implicit_member_scope();
        for call in &caches[a].calls {
            let Some(from) = owner_of(a, call.caller.as_str(), call.line) else {
                continue;
            };
            let candidates = by_name.get(call.name.as_str());
            // the receiver's type, read through every definition the map holds - see `coverage::infer`
            let recv = call.recv_type.as_ref().and_then(|r| reach.receiver(a, r, &call.name));
            // A bare or `self.` call to a name this file defines is the file's own, which the refs pass
            // resolved - or left unresolved, when the file's own definitions cannot say which. A qualified
            // call (`billing::parse()` beside a local `parse`) names somewhere else, and is resolved below.
            let own = call
                .qualifier
                .as_deref()
                .map_or(true, |q| module_segments(q).all(|s| SELF_QUALIFIERS.contains(&s)));
            if recv.is_none() && own && by_file_name.contains_key(&(a, call.name.as_str())) {
                continue;
            }
            let bare = call.qualifier.is_none() && !implicit_members;
            let qual: Vec<&str> = call
                .qualifier
                .as_deref()
                .map(|q| {
                    q.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            // a value from outside the project - a `Vec`, a `HashMap`'s entry, a dependency's client: the call
            // leaves the project, whatever function of the project shares the method's name
            if typed && recv == Some(Receiver::Outside) {
                continue;
            }
            // The receiver's type addresses the method exactly, which beats any name-based guess. Same-file
            // targets count too: the `refs` pass resolves plain calls, but `local.method()` needs the local's type
            // to know which method it means. An interface from outside the project reaches the project's
            // implementations of it, as maybes.
            if let Some(Receiver::Project(ty) | Receiver::Implemented(ty)) = &recv {
                let dispatch = reach.dispatch(a, ty, &call.name);
                // a same-named type in another language is another type
                let defined = |owners: &[String]| -> Vec<usize> {
                    owners
                        .iter()
                        .flat_map(|o| by_owner.get(&(o.as_str(), call.name.as_str())).into_iter().flatten().copied())
                        .filter(|&to| {
                            let NodeId(b, k) = g.nodes[to];
                            caches[b].language.family() == family && reach.may_name(caches, a, (b, k), call.test_ctx)
                        })
                        .collect()
                };
                let (runs, overrides) = (defined(&dispatch.runs), defined(&dispatch.overrides));
                let link = match runs[..] {
                    [_] => Link::Typed,
                    // the type has several methods of the name - overloads, or one inherited from two: the call
                    // may be any of them
                    _ => Link::Maybe,
                };
                edges.extend(runs.iter().filter(|&&to| to != from).map(|&to| (from, to, link)));
                // an implementation of the trait, an override in a subclass: what runs when the value is one
                edges.extend(overrides.iter().filter(|&&to| to != from && !runs.contains(&to)).map(|&to| (from, to, Link::Maybe)));
                if !runs.is_empty() || !overrides.is_empty() {
                    continue;
                }
                // In a typed language the type says which functions the call may reach: none of its own answers
                // (a type from outside the project, a trait's default), so no name may stand in for it
                if typed {
                    continue;
                }
            }
            // A method of a value whose type is not known: in a typed language only that type could say what the
            // call reaches, and no word of the value's text names a module (`parse(x).collect()`)
            let own_instance = call.qualifier.as_deref().is_some_and(|q| SELF_QUALIFIERS.contains(&q.trim()));
            if typed && call.on_value && !own_instance {
                continue;
            }
            // a typed path, read from its root in the caller's scope - see `Reach::path_to`
            let path = match call.qualifier.as_deref() {
                Some(q) if typed => Some(reach.path_to(a, caches[a].language, &caches[a].modules, q)),
                _ => None,
            };
            if path == Some(coverage::PathTo::Outside)
                || (typed && call.qualifier.is_none() && reach.external[a].contains(call.name.as_str()))
            {
                continue;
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
                    let NodeId(b, k) = g.nodes[to];
                    // calls cross runtime families only through an rpc, which has edges of its own below
                    if b == a || caches[b].language.family() != family {
                        return false;
                    }
                    if bare && caches[b].funcs.get(k).is_some_and(|f| f.owner.is_some()) {
                        return false;
                    }
                    // never one the caller's crate is not built against, or the caller could not name
                    if !reach.may_name(caches, a, (b, k), call.test_ctx) {
                        return false;
                    }
                    let by_import = imports_name.is_some_and(|s| s.contains(&b));
                    match path {
                        // The type a typed path ends at owns the callee, or the module it ends at holds a free
                        // one: in a file that module names, or one the caller imports it as. A word of the path
                        // matching some other file says nothing.
                        Some(coverage::PathTo::Within { module, owner }) => {
                            if caches[b].funcs.get(k).and_then(|f| f.owner.as_deref()) != owner {
                                return false;
                            }
                            let placed = module.map_or(true, |m| {
                                aliases[b].contains(m) || imported[a].get(m).is_some_and(|s| s.contains(&b))
                            });
                            placed || surface.contains(&b)
                        }
                        // `crate::f()`, `super::f()`: nothing in the path names another file
                        Some(_) => by_import || surface.contains(&b),
                        None => qual.iter().any(|q| aliases[b].contains(*q)) || by_import || surface.contains(&b),
                    }
                })
                .collect();
            // a path that names a crate settles which of two same-named modules it means
            if let Some(k) = krate {
                narrow(&mut evidenced, |&to| reach.crates.holds(k, g.nodes[to].0));
            }
            // Evidence for one definition is an edge. Evidence for several - two imported files defining the
            // name, two modules a qualifier fits - is a call that may reach any of them and is known to reach
            // none: kept apart, never walked as a call.
            match evidenced[..] {
                [to] => edges.push((from, to, Link::Evidenced)),
                [] => {}
                _ => edges.extend(evidenced.iter().map(|&to| (from, to, Link::Maybe))),
            }
        }
        edges
    });
    for (from, to, link) in cross.into_iter().flatten() {
        match link {
            Link::Maybe => {
                g.maybe_into[to].insert(from);
            }
            // a typed call counts once per caller, an evidenced one at every site
            Link::Typed | Link::Evidenced => {
                if g.out[from].insert(to) || link == Link::Evidenced {
                    g.into[to].insert(from);
                    g.call_sites[to] += 1;
                }
            }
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
    // a caller known to reach a definition is not one that only may
    let into = &g.into;
    for (to, maybe) in g.maybe_into.iter_mut().enumerate() {
        maybe.retain(|from| !into[to].contains(from));
    }
    g
}

// what a cross-file call has evidence for
#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    // the receiver's type names the one method - counted once per caller
    Typed,
    // a qualifier, import or crate path names the one definition - counted at every site
    Evidenced,
    // several definitions answer and nothing says which
    Maybe,
}
