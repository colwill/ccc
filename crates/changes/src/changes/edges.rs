use super::resolve::{resolve_call, Indexes, Via};
use super::services::assign;
use super::{EdgeSymbol, Impact, ServiceEdge, UnresolvedCall};
use crate::contracts::ContractIndex;
use crate::model::FileCache;
use crate::par;
use crate::paths::path_str;
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_EDGE_SYMBOLS: usize = 100;

// Detect cross-service edges, then overlay declared deps.
pub(super) fn detect_edges(
    idx: &Indexes,
    declared: &BTreeMap<String, Vec<String>>,
) -> (
    Vec<ServiceEdge>,
    BTreeMap<String, BTreeSet<String>>,
    Vec<UnresolvedCall>,
) {
    let mut edge_map: BTreeMap<(String, String), Vec<EdgeSymbol>> = BTreeMap::new();
    let mut symbol_callers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unresolved: Vec<UnresolvedCall> = Vec::new();
    let mut seen_unresolved: BTreeSet<(String, String)> = BTreeSet::new();

    let record = |from: &str, to: &str, sym: EdgeSymbol, map: &mut BTreeMap<_, Vec<EdgeSymbol>>| {
        let symbols: &mut Vec<EdgeSymbol> = map
            .entry((from.to_string(), to.to_string()))
            .or_default();
        if let Some(existing) = symbols.iter_mut().find(|s| s.symbol == sym.symbol) {
            // keep the strongest evidence we saw for this symbol
            if via_rank(&sym.via) < via_rank(&existing.via) {
                *existing = sym;
            }
        } else if symbols.len() < MAX_EDGE_SYMBOLS {
            symbols.push(sym);
        }
    };

    // every call resolved at once from the indexes alone - recorded below in call order, as before
    let resolved = par::map(idx.calls.len(), |k| resolve_call(&idx.calls[k], idx));
    for (call, outcome) in idx.calls.iter().zip(resolved) {
        match outcome {
            Ok((target, via)) => {
                symbol_callers
                    .entry(call.name.clone())
                    .or_default()
                    .insert(call.service.clone());
                record(
                    &call.service,
                    &target,
                    EdgeSymbol {
                        symbol: call.name.clone(),
                        file: call.file.clone(),
                        line: call.line,
                        via: via.label().to_string(),
                        kind: "call".to_string(),
                    },
                    &mut edge_map,
                );
            }
            Err((reason, candidates)) => {
                // `local` and `undefined` are not project dependencies at all
                if !matches!(reason.as_str(), "ambiguous" | "no-evidence") {
                    continue;
                }
                let key = (call.service.clone(), call.name.clone());
                if seen_unresolved.insert(key) && unresolved.len() < MAX_EDGE_SYMBOLS {
                    unresolved.push(UnresolvedCall {
                        symbol: call.name.clone(),
                        file: call.file.clone(),
                        line: call.line,
                        from: call.service.clone(),
                        reason,
                        candidates,
                    });
                }
            }
        }
    }

    // using another service's type is a dependency even with no call
    for t in &idx.type_refs {
        let Some(svcs) = idx.type_services.get(&t.type_name) else { continue };
        let targets: Vec<&String> = svcs.iter().filter(|s| **s != t.service).collect();
        if let [target] = targets[..] {
            record(
                &t.service,
                target,
                EdgeSymbol {
                    symbol: t.type_name.clone(),
                    file: t.file.clone(),
                    line: t.line,
                    via: Via::TypeReference.label().to_string(),
                    kind: "type".to_string(),
                },
                &mut edge_map,
            );
        }
    }

    let mut declared_set = BTreeSet::new();
    for (from, tos) in declared {
        for to in tos {
            declared_set.insert((from.clone(), to.clone()));
            edge_map.entry((from.clone(), to.clone())).or_default();
        }
    }

    let edges = edge_map
        .into_iter()
        .map(|((from, to), mut symbols)| {
            symbols.sort_by(|a, b| a.symbol.cmp(&b.symbol));
            ServiceEdge {
                declared: declared_set.contains(&(from.clone(), to.clone())),
                detected: !symbols.is_empty(),
                from,
                to,
                symbols,
            }
        })
        .collect();
    unresolved.sort_by(|a, b| (&a.from, &a.symbol).cmp(&(&b.from, &b.symbol)));
    (edges, symbol_callers, unresolved)
}

// Service edges an rpc makes: the caller's service depends on each handler's, and both on the
// schema's - so a changed `.proto` reaches everything generated from it, in every language.
pub(super) fn merge_rpc_edges(
    edges: &mut Vec<ServiceEdge>,
    symbol_callers: &mut BTreeMap<String, BTreeSet<String>>,
    unresolved: &mut Vec<UnresolvedCall>,
    caches: &[FileCache],
    matchers: &[(String, GlobSet)],
    contracts: &ContractIndex,
) {
    let services_of = |fi: usize| assign(matchers, &path_str(&caches[fi].rel_path));
    let symbol = |key: &str, file: &str, line: usize, kind: &str| EdgeSymbol {
        symbol: key.to_string(),
        file: file.to_string(),
        line,
        via: crate::contracts::VIA.to_string(),
        kind: kind.to_string(),
    };
    let mut linked: BTreeSet<(String, usize)> = BTreeSet::new();
    for link in &contracts.callers {
        let c = &contracts.contracts[link.contract];
        let file = path_str(&caches[link.file].rel_path);
        let line = caches[link.file].calls[link.call].line;
        linked.insert((file.clone(), line));
        for from in services_of(link.file) {
            for h in contracts.handlers_of(link.contract) {
                for to in services_of(h.def.0).into_iter().filter(|to| *to != from) {
                    add_edge_symbol(edges, &from, &to, symbol(&c.key, &file, line, "call"));
                    symbol_callers
                        .entry(caches[h.def.0].funcs[h.def.1].name.clone())
                        .or_default()
                        .insert(from.clone());
                }
            }
            if let Some((schema, _)) = c.def {
                for to in services_of(schema).into_iter().filter(|to| *to != from) {
                    add_edge_symbol(edges, &from, &to, symbol(&c.key, &file, line, "type"));
                }
            }
        }
    }
    // a handler depends on its schema just as a caller does
    for h in &contracts.handlers {
        let c = &contracts.contracts[h.contract];
        let Some((schema, _)) = c.def else { continue };
        let file = path_str(&caches[h.def.0].rel_path);
        let line = caches[h.def.0].funcs[h.def.1].line;
        for from in services_of(h.def.0) {
            for to in services_of(schema).into_iter().filter(|to| *to != from) {
                add_edge_symbol(edges, &from, &to, symbol(&c.key, &file, line, "type"));
            }
        }
    }
    // a call the schema accounts for is not an unresolved one
    unresolved.retain(|u| !linked.contains(&(u.file.clone(), u.line)));
    edges.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
}

// one piece of evidence on the edge `from -> to`, creating the edge if needed
fn add_edge_symbol(edges: &mut Vec<ServiceEdge>, from: &str, to: &str, symbol: EdgeSymbol) {
    match edges.iter_mut().find(|e| e.from == from && e.to == to) {
        Some(edge) => {
            let seen = edge
                .symbols
                .iter()
                .any(|s| s.symbol == symbol.symbol && s.line == symbol.line && s.file == symbol.file);
            if !seen {
                edge.symbols.push(symbol);
            }
            edge.detected = true;
        }
        None => edges.push(ServiceEdge {
            from: from.to_string(),
            to: to.to_string(),
            declared: false,
            detected: true,
            symbols: vec![symbol],
        }),
    }
}

// strongest evidence first, so an edge reports the best reason it has
fn via_rank(via: &str) -> usize {
    match via {
        "receiver-type" | "rpc" => 0,
        "qualifier" => 1,
        "project" => 2,
        "import" => 3,
        "type-reference" => 4,
        _ => 5,
    }
}

// changed services + everything that (transitively) calls them, BFS so each
// impacted service records its shortest chain from a changed one
pub(super) fn impact_closure(changed: &BTreeSet<String>, edges: &[ServiceEdge]) -> Vec<Impact> {
    let mut rev: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for e in edges {
        rev.entry(&e.to).or_default().insert(&e.from);
    }

    let mut impact: BTreeMap<String, Impact> = BTreeMap::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for s in changed {
        impact.insert(
            s.clone(),
            Impact {
                service: s.clone(),
                reason: "changed".into(),
                path: vec![s.clone()],
            },
        );
        queue.push_back(s.clone());
    }
    while let Some(s) = queue.pop_front() {
        let Some(callers) = rev.get(s.as_str()) else { continue };
        let base_path = impact.get(&s).map(|i| i.path.clone()).unwrap_or_default();
        for caller in callers {
            if impact.contains_key(*caller) {
                continue;
            }
            let mut path = base_path.clone();
            path.push((*caller).to_string());
            impact.insert(
                (*caller).to_string(),
                Impact {
                    service: (*caller).to_string(),
                    reason: "dependency".into(),
                    path,
                },
            );
            queue.push_back((*caller).to_string());
        }
    }
    impact.into_values().collect()
}
