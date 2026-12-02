use super::*;

// A query ending in a separator (`clap::`, `client.`) names a bare qualifier: list everything under it
// rather than looking for a symbol literally called "clap::".
pub(super) fn split_query(query: &str) -> (Option<&str>, &str) {
    let q = query.trim();
    for sep in ["::", "."] {
        if let Some(prefix) = q.strip_suffix(sep) {
            let prefix = prefix.trim();
            return if prefix.is_empty() {
                (None, "")
            } else {
                (Some(prefix), "")
            };
        }
    }
    split_qualified(q)
}

pub(super) fn q_find(map: &MapState, query: &str, kind: &str) -> Result<Value, String> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Err("empty query".into());
    }
    if !matches!(
        kind,
        "any" | "func" | "const" | "note" | "call" | "type" | "import"
    ) {
        return Err(format!(
            "kind '{kind}' not one of any|func|const|note|call|type|import"
        ));
    }
    let (qualifier_raw, want_name) = split_query(query);
    let want_qualifier = qualifier_raw.map(|s| s.to_ascii_lowercase());
    let want_name = want_name.to_ascii_lowercase();

    let qualifier_only = want_name.is_empty() && want_qualifier.is_some();
    if want_name.is_empty() && want_qualifier.is_none() {
        return Err(format!(
            "query '{query}' names no symbol; use `mod::` to list a qualifier"
        ));
    }

    // qualified queries (`serde_json::to_string`) resolve against call sites;
    // under `any` unqualified calls stay out so definitions aren't drowned.
    // uses (enum variants, consts) are constant-like and rare, so they are
    // searched under `any` even unqualified
    let search_calls = kind == "call" || (kind == "any" && want_qualifier.is_some());
    let search_uses = matches!(kind, "any" | "call");
    // a qualifier-only query is about where a module is used, so definitions
    // (which carry no qualifier) cannot answer it
    let search_defs = !qualifier_only;
    let mut results = Vec::new();
    for c in &map.caches {
        let path = map.path_of(c);
        if search_defs && matches!(kind, "any" | "func") {
            for f in &c.funcs {
                if f.name.to_ascii_lowercase().contains(&q) {
                    results.push(json!({
                        "kind": "func", "file": path, "line": f.line, "col": f.col,
                        "name": f.name, "ret": f.ret, "doc": f.comment,
                        "owner": f.owner,
                        "span": [f.start_line, f.end_line],
                    }));
                }
            }
        }
        if search_defs && matches!(kind, "any" | "const") {
            for k in &c.consts {
                if k.name.to_ascii_lowercase().contains(&q) {
                    results.push(json!({
                        "kind": "const", "file": path, "line": k.line,
                        "name": k.name, "type": k.ty,
                    }));
                }
            }
        }
        // type definitions: structs, enums, traits, classes, interfaces,
        // aliases. Extracted all along, searchable only since they were wired
        // in here - a struct used purely through its type was invisible.
        if search_defs && matches!(kind, "any" | "type") {
            for t in &c.types {
                if t.name.to_ascii_lowercase().contains(&q) {
                    results.push(json!({
                        "kind": "type", "file": path, "line": t.line,
                        "name": t.name, "type": t.kind,
                    }));
                }
            }
        }
        if search_defs && matches!(kind, "any" | "note") {
            for n in &c.notes {
                if n.text.to_ascii_lowercase().contains(&q) {
                    results.push(json!({
                        "kind": "note", "file": path, "line": n.line, "text": n.text,
                    }));
                }
            }
        }
        // import statements
        if matches!(kind, "any" | "import") {
            for imp in &c.imports {
                let module_ok = match (&want_qualifier, qualifier_only) {
                    (Some(w), true) => qualifier_under(Some(&imp.module), w),
                    (Some(w), false) => {
                        qualifier_matches(Some(&imp.module.to_ascii_lowercase()), w)
                    }
                    (None, _) => imp.module.to_ascii_lowercase().contains(&q),
                };
                let bound: Vec<&String> = imp
                    .names
                    .iter()
                    .filter(|n| {
                        want_name.is_empty() || n.to_ascii_lowercase().contains(&want_name)
                    })
                    .collect();
                let hit = if qualifier_only {
                    module_ok
                } else if want_qualifier.is_some() {
                    module_ok && !bound.is_empty()
                } else {
                    module_ok || !bound.is_empty()
                };
                if hit {
                    results.push(json!({
                        "kind": "import", "file": path, "line": imp.line,
                        "name": bound.first().map(|n| n.as_str()).unwrap_or(&imp.module),
                        "module": imp.module, "names": imp.names,
                    }));
                }
            }
        }
        let sites = c
            .calls
            .iter()
            .map(|s| ("call", s))
            .filter(|_| search_calls)
            .chain(c.uses.iter().map(|s| ("use", s)).filter(|_| search_uses));
        for (site_kind, site) in sites {
            let name_ok = qualifier_only || site.name.to_ascii_lowercase().contains(&want_name);
            let qualifier_ok = match (&want_qualifier, qualifier_only) {
                (None, _) => true,
                (Some(w), true) => qualifier_under(site.qualifier.as_deref(), w),
                (Some(w), false) => site
                    .qualifier
                    .as_deref()
                    .map(|cq| qualifier_matches(Some(&cq.to_ascii_lowercase()), w))
                    .unwrap_or(false),
            };
            if name_ok && qualifier_ok {
                results.push(json!({
                    "kind": site_kind, "file": path, "line": site.line,
                    "name": site.name, "qualifier": site.qualifier,
                    "caller": site.caller, "test_ctx": site.test_ctx,
                }));
            }
        }
    }
    // report what was actually looked at
    let mut searched: Vec<&str> = Vec::new();
    for (name, on) in [
        ("func", search_defs && matches!(kind, "any" | "func")),
        ("const", search_defs && matches!(kind, "any" | "const")),
        ("type", search_defs && matches!(kind, "any" | "type")),
        ("note", search_defs && matches!(kind, "any" | "note")),
        ("import", matches!(kind, "any" | "import")),
        ("call", search_calls),
        ("use", search_uses),
    ] {
        if on {
            searched.push(name);
        }
    }
    let total = results.len();
    results.truncate(FIND_CAP);
    let mut out = json!({
        "query": query,
        "kind": kind,
        "qualifier": qualifier_raw,
        "count": total,
        "truncated": total > FIND_CAP,
        "searched": searched,
        "results": results,
    });
    if total == 0 {
        out["miss"] = json!(true);
        let probe = if want_name.is_empty() {
            want_qualifier.clone().unwrap_or_default()
        } else {
            want_name.clone()
        };
        out["suggestions"] = Value::Array(nearest_names(map, &probe, 8));
        add_miss_evidence(map, &mut out, qualifier_raw);
        // the query as written: a qualifier narrows text the way it narrows sites
        if let Some(w) = withdrawn_matches(map, query.trim(), false) {
            out["withdrawn"] = w;
        }
    }
    Ok(out)
}

// `serde_json::to_string` / `client.charge` -> (Some("serde_json"), "to_string");
// a bare name passes through as (None, name).
fn split_qualified(symbol: &str) -> (Option<&str>, &str) {
    let by_colons = symbol.rfind("::").map(|i| (i, i + 2));
    let by_dot = symbol.rfind('.').map(|i| (i, i + 1));
    let sep = match (by_colons, by_dot) {
        (Some(a), Some(b)) => Some(if a.0 > b.0 { a } else { b }),
        (a, b) => a.or(b),
    };
    match sep {
        Some((start, end)) if end < symbol.len() => {
            let name = &symbol[end..];
            let qualifier = symbol[..start].trim();
            if qualifier.is_empty() {
                (None, name)
            } else {
                (Some(qualifier), name)
            }
        }
        _ => (None, symbol),
    }
}

// a call qualifier matches when its identifier segments end with the wanted segments:
// want `serde_json` matches `serde_json`; want `a::b` matches `x::a::b` but not `b`.
fn qualifier_matches(call_qualifier: Option<&str>, want: &str) -> bool {
    let Some(cq) = call_qualifier else {
        return false;
    };
    fn segs(s: &str) -> Vec<&str> {
        s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|seg| !seg.is_empty())
            .collect()
    }
    let have = segs(cq);
    let want = segs(want);
    !want.is_empty() && have.len() >= want.len() && have[have.len() - want.len()..] == want[..]
}

// `money::` asks for everything *under* a qualifier, so it matches by prefix
fn qualifier_under(call_qualifier: Option<&str>, want: &str) -> bool {
    let segs = |s: &str| -> Vec<String> {
        s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|seg| !seg.is_empty())
            .map(|seg| seg.to_ascii_lowercase())
            .collect()
    };
    let Some(cq) = call_qualifier else {
        return false;
    };
    let have = segs(cq);
    let want = segs(want);
    !want.is_empty() && have.len() >= want.len() && have[..want.len()] == want[..]
}

// Levenshtein dist
pub(super) fn edit_distance(a: &str, b: &str, cap: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > cap {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            row_min = row_min.min(cur[j]);
        }
        if row_min > cap {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b.len()];
    (d <= cap).then_some(d)
}

const BAND: usize = 1000;

pub(super) fn name_distance(want: &str, have: &str) -> Option<usize> {
    if want == have {
        return Some(0);
    }
    if have.contains(want) || want.contains(have) {
        return Some(BAND + have.len().abs_diff(want.len()).min(BAND - 1));
    }
    Some(2 * BAND + edit_distance(want, have, std::cmp::max(2, want.len() / 3))?)
}

// nearest indexed names to a query that found nothing
fn nearest_names(map: &MapState, want: &str, limit: usize) -> Vec<Value> {
    let want = want.trim().to_ascii_lowercase();
    if want.is_empty() {
        return Vec::new();
    }
    // a definition is a more useful suggestion than the import that binds it
    let rank = |kind: &str| match kind {
        "type" => 0,
        "func" => 1,
        "const" => 2,
        _ => 3,
    };
    let mut seen: BTreeSet<(String, &'static str)> = BTreeSet::new();
    let mut scored: Vec<(usize, usize, String, &'static str, String)> = Vec::new();
    for c in &map.caches {
        let path = map.path_of(c);
        let named = c
            .funcs
            .iter()
            .map(|f| (f.name.as_str(), "func"))
            .chain(c.consts.iter().map(|k| (k.name.as_str(), "const")))
            .chain(c.types.iter().map(|t| (t.name.as_str(), "type")))
            .chain(
                c.imports
                    .iter()
                    .flat_map(|i| i.names.iter().map(|n| (n.as_str(), "import"))),
            );
        for (name, kind) in named {
            if !seen.insert((name.to_ascii_lowercase(), kind)) {
                continue;
            }
            if let Some(score) = name_distance(&want, &name.to_ascii_lowercase()) {
                scored.push((score, rank(kind), name.to_string(), kind, path.clone()));
            }
        }
    }
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    // one row per name
    let mut named: BTreeSet<String> = BTreeSet::new();
    scored
        .into_iter()
        .filter(|(_, _, name, _, _)| named.insert(name.to_ascii_lowercase()))
        .take(limit)
        .map(|(_, _, name, kind, file)| json!({"name": name, "kind": kind, "file": file}))
        .collect()
}

// the kinds a lookup actually searched
const SEARCHED_KINDS: &[&str] = &[
    "func", "const", "type", "call", "use", "construct", "import", "reexport",
];

// the module name a file's contents are reachable under from outside it
fn file_facade(map: &MapState, c: &FileCache) -> Option<String> {
    let stem = c.rel_path.file_stem().and_then(|s| s.to_str())?;
    match stem {
        "lib" => map.facade.clone(),
        "mod" | "__init__" => c
            .rel_path
            .parent()
            .and_then(std::path::Path::file_name)
            .and_then(|s| s.to_str())
            .map(str::to_string),
        _ => Some(stem.to_string()),
    }
}

// one place a symbol is re-exported: which file publishes it, under what name,
// and which module it actually came from
struct Route {
    facade: String,
    module: String,
    file: String,
    line: usize,
    glob: bool,
}

// Where `name` is re-exported to, restricted to routes a `qualifier` could mean.
fn reexport_routes(map: &MapState, name: &str, qualifier: Option<&str>) -> Vec<Route> {
    let mut routes = Vec::new();
    for c in &map.caches {
        let Some(facade) = file_facade(map, c) else {
            continue;
        };
        for imp in c.imports.iter().filter(|i| i.reexport) {
            let glob = imp.names.is_empty();
            if !glob && !imp.names.iter().any(|n| n == name) {
                continue;
            }
            // facade and the module it re-exports from 
            // both are paths a caller legitimately writes, so both have to match
            let via = format!("{facade}::{}", imp.module);
            let wanted = match qualifier {
                None => true,
                Some(q) => {
                    qualifier_matches(Some(&facade), q) || qualifier_matches(Some(&via), q)
                }
            };
            if wanted {
                routes.push(Route {
                    facade: facade.clone(),
                    module: imp.module.clone(),
                    file: map.path_of(c),
                    line: imp.line,
                    glob,
                });
            }
        }
    }
    routes
}

// what the map knows about a *qualifier* whose symbol missed
fn qualifier_evidence(map: &MapState, qualifier: &str) -> (usize, Vec<String>) {
    let mut sites = 0usize;
    let mut examples = Vec::new();

    let note = |path: &str, line: usize, sites: &mut usize, examples: &mut Vec<String>| {
        *sites += 1;
        let at = format!("{path}:{line}");
        if examples.len() < 3 && !examples.contains(&at) {
            examples.push(at);
        }
    };
    for c in &map.caches {
        let path = map.path_of(c);
        for site in c.calls.iter().chain(c.uses.iter()) {
            if qualifier_under(site.qualifier.as_deref(), qualifier) {
                note(&path, site.line, &mut sites, &mut examples);
            }
        }
        for imp in &c.imports {
            if qualifier_under(Some(&imp.module), qualifier) {
                note(&path, imp.line, &mut sites, &mut examples);
            }
        }
    }
    (sites, examples)
}

// Attach the qualifier verdict to a zero-hit result.
fn add_miss_evidence(map: &MapState, out: &mut Value, qualifier: Option<&str>) {
    let Some(q) = qualifier else { return };
    let head = q.split([':', '.']).next().unwrap_or(q);
    let (sites, examples) = qualifier_evidence(map, q);
    out["qualifier_sites"] = json!(sites);
    out["qualifier_examples"] = json!(examples);

    match map.external_named(head) {
        Some(dep) => {
            out["declared"] = json!(true);
            out["external_dependency"] = dep.json();
        }
        None => out["declared"] = json!(false),
    }
}

// text matches listed for code `ccc:skip` withdrew
const WITHDRAWN_CAP: usize = 25;

// a file to search as text, and the line spans to keep to - all of it when `None`
type Region<'a> = (String, Option<&'a [(usize, usize)]>);

// Lines naming `name` in code `ccc:skip` withdrew, read as text: the map holds nothing there, so a miss
// is not evidence of absence until they are ruled out. `None` when nothing is withdrawn.
fn withdrawn_matches(map: &MapState, name: &str, whole_word: bool) -> Option<Value> {
    let regions: Vec<Region> = map
        .withdrawn
        .iter()
        .map(|f| (f.clone(), None))
        .chain(
            map.caches
                .iter()
                .filter(|c| !c.withdrawn.is_empty())
                .map(|c| (map.path_of(c), Some(c.withdrawn.as_slice()))),
        )
        .collect();
    if regions.is_empty() || name.is_empty() {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let mut hits: Vec<(bool, Value)> = Vec::new();
    for (path, spans) in &regions {
        let Ok(src) = std::fs::read_to_string(map.root.join(path)) else { continue };
        for (i, text) in src.lines().enumerate() {
            let line = i + 1;
            if spans.is_some_and(|s| !s.iter().any(|&(a, b)| line >= a && line <= b)) {
                continue;
            }
            let found = if whole_word {
                names_word(text, name)
            } else {
                text.to_ascii_lowercase().contains(&lower)
            };
            if found {
                let shown: String = text.trim().chars().take(160).collect();
                hits.push((
                    looks_like_definition(text, name),
                    json!({"file": path, "line": line, "text": shown}),
                ));
            }
        }
    }
    let total = hits.len();
    // definitions first; the sort is stable, so source order holds within each
    hits.sort_by_key(|(def, _)| !def);
    Some(json!({
        "files": map.withdrawn,
        "functions": regions
            .iter()
            .filter_map(|(p, s)| s.map(|s| json!({"file": p, "spans": s.len()})))
            .collect::<Vec<_>>(),
        "match_count": total,
        "matches": hits.into_iter().take(WITHDRAWN_CAP).map(|(_, v)| v).collect::<Vec<_>>(),
    }))
}

// `name` as a whole identifier, not inside a longer one
fn names_word(text: &str, name: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(ident)
            && !text[i + name.len()..].chars().next().is_some_and(ident)
    })
}

// does the identifier `name` sits in follow a definition keyword - `fn`,
// `def`, `class`, ... - or open an odin `name :: proc` binding
fn looks_like_definition(text: &str, name: &str) -> bool {
    const WORDS: &[&str] = &[
        "fn", "def", "func", "function", "class", "struct", "enum", "trait", "interface",
        "type", "const", "let", "var", "static", "impl", "union", "mod", "namespace", "proc",
    ];
    // ascii lowering keeps every byte offset, so `at` indexes `text` as well
    let Some(at) = text.to_ascii_lowercase().find(&name.to_ascii_lowercase()) else {
        return false;
    };
    let start = text[..at]
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    let last = text[..start]
        .trim_end()
        .rsplit(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("");
    WORDS.contains(&last) || text[start..].split_once(" :: ").is_some_and(|(id, _)| !id.contains(' '))
}

pub(super) fn q_references(map: &MapState, symbol: &str) -> Result<Value, String> {
    let symbol = symbol.trim();
    if symbol.is_empty() {
        return Err("empty symbol".into());
    }
    let (qualifier, name) = split_qualified(symbol);
    let mut definitions = Vec::new();
    let mut narrowed_defs = Vec::new();
    let mut references = Vec::new();
    let names_it = |q: &str, candidate: &str| crate::changes::qualifier_names_service(q, candidate);
    // a qualifier may name a facade rather than the file the definition sits in
    let routes = reexport_routes(map, name, qualifier);
    let via_reexport = |stem: &str, owner: Option<&str>| {
        qualifier.is_some()
            && routes
                .iter()
                .any(|r| names_it(&r.module, stem) || owner.is_some_and(|o| names_it(&r.module, o)))
    };
    for c in &map.caches {
        let path = map.path_of(c);
        let stem = c
            .rel_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        for f in &c.funcs {
            if f.name == name {
                let def = json!({
                    "kind": "func", "file": path, "line": f.line, "col": f.col,
                    "ret": f.ret, "doc": f.comment, "owner": f.owner,
                    "span": [f.start_line, f.end_line],
                });
                // `money::charge` narrows by file stem; `Encoding::parse`
                // narrows by the type the method hangs off. Without the owner
                // check every `X::new` collapsed onto whichever project
                // function happened to be called `new`.
                let narrows = qualifier.is_some_and(|q| {
                    names_it(q, stem) || f.owner.as_deref().is_some_and(|o| names_it(q, o))
                }) || via_reexport(stem, f.owner.as_deref());
                if narrows {
                    narrowed_defs.push(def.clone());
                }
                definitions.push(def);
            }
        }
        for k in &c.consts {
            if k.name == name {
                let def = json!({
                    "kind": "const", "file": path, "line": k.line, "type": k.ty,
                });
                // `money::MAX` narrows by file stem, `Encoding::O200kBase`
                // by the owning enum recorded as the const's type
                let narrows = qualifier.is_some_and(|q| {
                    names_it(q, stem) || k.ty.as_deref().is_some_and(|t| names_it(q, t))
                }) || via_reexport(stem, k.ty.as_deref());
                if narrows {
                    narrowed_defs.push(def.clone());
                }
                definitions.push(def);
            }
        }
        for t in &c.types {
            if t.name == name {
                let def = json!({
                    "kind": "type", "file": path, "line": t.line, "type": t.kind,
                });
                if qualifier.is_some_and(|q| names_it(q, stem)) || via_reexport(stem, None) {
                    narrowed_defs.push(def.clone());
                }
                definitions.push(def);
            }
        }
        // a construction is how a type is used when nothing calls it: a struct
        // literal or a `new` names the type the way a call names a function
        for (kind, site) in c
            .calls
            .iter()
            .map(|s| ("call", s))
            .chain(c.uses.iter().map(|s| ("use", s)))
            .chain(c.constructs.iter().map(|s| ("construct", s)))
        {
            let qualifier_ok = match qualifier {
                None => true,
                Some(q) => qualifier_matches(site.qualifier.as_deref(), q),
            };
            if site.name == name && qualifier_ok {
                references.push(json!({
                    "kind": kind, "file": path, "line": site.line, "caller": site.caller,
                    "qualifier": site.qualifier, "test_ctx": site.test_ctx,
                }));
            }
        }
        // An import binds a name without ever calling it. This is the only
        // evidence a derive macro, a trait or a type-only dependency leaves.
        for imp in &c.imports {
            let bound = imp.names.iter().any(|n| n == name);
            // `use foo::bar::*` binds nothing but still names `bar`
            let tail_named = imp.names.is_empty()
                && imp
                    .module
                    .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                    .next()
                    .is_some_and(|seg| seg == name);
            let qualifier_ok = match qualifier {
                None => true,
                Some(q) => qualifier_matches(Some(&imp.module), q),
            };
            if (bound || tail_named) && qualifier_ok {
                // a re-export is not a use of the symbol, it is a second route
                // to it - the difference between "someone depends on this" and
                // "this is published API", which is exactly what a caller
                // weighing a rename needs to tell apart
                references.push(json!({
                    "kind": if imp.reexport { "reexport" } else { "import" },
                    "file": path, "line": imp.line,
                    "module": imp.module, "names": imp.names,
                }));
            }
        }
    }
    // A qualifier that names a file or an owning type narrows the definitions
    // to it. When it narrows nothing, the bare-name matches are not this
    // symbol at all - `Regex::new` is not the project's `Dir::new` - so they
    // are withheld from `definitions` and reported separately as what they are.
    let mut name_only = Vec::new();
    if !narrowed_defs.is_empty() {
        definitions = narrowed_defs;
    } else if qualifier.is_some() && !definitions.is_empty() {
        name_only = std::mem::take(&mut definitions);
    }
    // Whether this symbol is published, however the caller happened to spell the
    // lookup. A rename that reads as local is not local when a crate root
    // re-exports the name, and nothing else in the answer says so.
    let public = if qualifier.is_some() {
        reexport_routes(map, name, None)
    } else {
        routes
    };
    let defined_in = |module: &str| {
        definitions.iter().any(|d| {
            d.get("file")
                .and_then(|f| f.as_str())
                .map(std::path::Path::new)
                .and_then(std::path::Path::file_stem)
                .and_then(|s| s.to_str())
                .is_some_and(|stem| names_it(module, stem))
        })
    };
    let mut seen_export = BTreeSet::new();
    let exported_as: Vec<Value> = public
        .iter()
        .filter(|r| !r.glob || defined_in(&r.module))
        .filter_map(|r| {
            let path = format!("{}::{name}", r.facade);
            let at = format!("{}:{}", r.file, r.line);
            seen_export.insert((path.clone(), at.clone())).then(|| {
                json!({"path": path, "from": r.module, "at": at})
            })
        })
        .collect();

    let total_refs = references.len();
    references.truncate(REFS_CAP);
    let mut out = json!({
        "symbol": symbol,
        "name": name,
        "qualifier": qualifier,
        "counts": {"definitions": definitions.len(), "references": total_refs},
        "truncated": total_refs > REFS_CAP,
        "searched": SEARCHED_KINDS,
        "definitions": definitions,
        "references": references,
    });
    if !name_only.is_empty() {
        let shown: Vec<Value> = name_only.into_iter().take(REFS_CAP).collect();
        out["name_only_matches"] = Value::Array(shown);
    }
    if !exported_as.is_empty() {
        out["exported_as"] = Value::Array(exported_as);
    }
    let rpcs = rpc_references(map, symbol, qualifier, name);
    if !rpcs.is_empty() {
        out["rpcs"] = Value::Array(rpcs);
    }
    let miss = out["counts"]["definitions"] == 0 && total_refs == 0 && out.get("rpcs").is_none();
    // Withdrawn code is searched on a hit too: `references` is the check before
    // a rename or a delete, and a caller the map cannot see still breaks.
    if let Some(w) = withdrawn_matches(map, name, true).filter(|w| miss || jnum(w, "match_count") > 0) {
        out["withdrawn"] = w;
    }
    // A miss is an answer, not an error: say what was covered and what to try,
    // so the lookup can be carried on rather than abandoned.
    if miss {
        out["miss"] = json!(true);
        out["suggestions"] = Value::Array(nearest_names(map, name, 8));
        add_miss_evidence(map, &mut out, qualifier);
    }
    Ok(out)
}

// The rpcs a lookup names, with each one's schema, handlers and stub call sites in any language -
// the only part of `references` that crosses a language, since each spells the name its own way.
fn rpc_references(map: &MapState, symbol: &str, qualifier: Option<&str>, name: &str) -> Vec<Value> {
    // the wire form `acme.billing.v1.Billing/CreateInvoice`
    let (qualifier, name) = match symbol.rsplit_once('/') {
        Some((q, n)) if !n.is_empty() => (Some(q).filter(|q| !q.is_empty()), n),
        _ => (qualifier, name),
    };
    let idx = &map.contracts;
    let lang = |fi: usize| map.caches[fi].language.as_str();
    idx.matching(name, qualifier)
        .into_iter()
        .map(|ci| {
            let c = &idx.contracts[ci];
            let handlers: Vec<Value> = idx
                .handlers_of(ci)
                .map(|h| {
                    let f = &map.caches[h.def.0].funcs[h.def.1];
                    json!({
                        "file": map.path_of(&map.caches[h.def.0]), "line": f.line,
                        "function": f.name, "owner": f.owner, "language": lang(h.def.0),
                        "evidence": h.evidence.label(),
                    })
                })
                .collect();
            let callers: Vec<Value> = idx
                .callers_of(ci)
                .take(REFS_CAP)
                .map(|l| {
                    let site = &map.caches[l.file].calls[l.call];
                    json!({
                        "file": map.path_of(&map.caches[l.file]), "line": site.line,
                        "name": site.name, "caller": site.caller, "language": lang(l.file),
                        "test_ctx": site.test_ctx, "evidence": l.evidence.label(),
                    })
                })
                .collect();
            json!({
                "key": c.key,
                "schema": {"file": c.file, "line": c.line, "in_project": c.def.is_some()},
                "request": c.request,
                "response": c.response,
                "handlers": handlers,
                "callers": callers,
                "counts": {"handlers": idx.handlers_of(ci).count(), "callers": idx.callers_of(ci).count()},
            })
        })
        .collect()
}
