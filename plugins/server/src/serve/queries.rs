use super::*;

// `prefix` narrows the overview to one subtree; totals then describe the filtered set, with the
// project-wide file count alongside so a filtered answer is never mistaken for the whole project
pub(super) fn q_index(map: &MapState, prefix: Option<&str>) -> Value {
    let want = prefix
        .map(|p| {
            p.trim()
                .trim_start_matches("./")
                .trim_matches('/')
                .to_string()
        })
        .filter(|p| !p.is_empty());
    let mut totals = Counts::default();
    let mut files: Vec<Value> = Vec::new();
    for c in &map.caches {
        let path = map.path_of(c);
        if let Some(w) = &want {
            if path != *w && !path.starts_with(&format!("{w}/")) {
                continue;
            }
        }
        let n = c.counts();
        totals.add(n);
        files.push(json!({
            "path": path,
            "language": c.language.as_str(),
            "funcs": n.funcs,
            "consts": n.consts,
            "refs": n.refs,
            "notes": n.notes,
            "mods": n.mods,
            "exports": n.reexports,
        }));
    }
    let withdrawn: Vec<&String> = map
        .withdrawn
        .iter()
        .filter(|p| want.as_ref().map_or(true, |w| *p == w || p.starts_with(&format!("{w}/"))))
        .collect();
    let mut out = json!({
        "root": map.root_label,
        "generated": map.ts,
        // discovered but withdrawn by `ccc:skip` - named so a reader of the rows
        // does not take the file for missing
        "withdrawn": withdrawn,
        "ignore_skip": crate::extract::skips_ignored(),
        "totals": {
            "files": files.len(),
            "funcs": totals.funcs,
            "consts": totals.consts,
            "refs": totals.refs,
            "notes": totals.notes,
            "mods": totals.mods,
            "exports": totals.reexports,
        },
        "project_files": map.caches.len(),
        "files": files,
    });
    if let Some(w) = want {
        // a filter that matches nothing is an answer, not an error - say which
        // top-level directories the map does hold
        if out["files"].as_array().is_some_and(|a| a.is_empty()) {
            let mut tops: BTreeSet<String> = BTreeSet::new();
            for c in &map.caches {
                let p = map.path_of(c);
                tops.insert(match p.split_once('/') {
                    Some((d, _)) => format!("{d}/"),
                    None => p,
                });
            }
            out["available"] = json!(tops.into_iter().collect::<Vec<_>>());
        }
        out["filter"] = json!(w);
    }
    out
}

// File-level dependency edges from imports and calls; a call counts only when its qualifier names the
// target module or the callee is imported from it; name-only matches (`.ok()` vs `fn ok`) are excluded.
pub(super) fn q_dependencies(map: &MapState, file: Option<&str>) -> Result<Value, String> {
    let defs = map.def_files();
    fn path_segs(s: &str) -> impl Iterator<Item = &str> {
        s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
    }
    let stems: Vec<&str> = map
        .caches
        .iter()
        .map(|c| c.rel_path.file_stem().and_then(|s| s.to_str()).unwrap_or(""))
        .collect();
    // names a file answers to: its stem, a facade file's containing directory
    // (pkg/__init__.py, utils/index.ts, sub/mod.rs), and - for the crate root -
    // the Cargo package name (`codecache::scan(..)` in main.rs names lib.rs)
    let mut stem_files: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, s) in stems.iter().enumerate() {
        stem_files.entry(s.to_string()).or_default().push(i);
        if matches!(*s, "__init__" | "index" | "mod") {
            if let Some(dir) = map.caches[i]
                .rel_path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|d| d.to_str())
            {
                stem_files.entry(dir.to_string()).or_default().push(i);
            }
        }
    }
    if let Some(pkg) = cargo_package_name(&map.root) {
        if let Some(i) = map
            .caches
            .iter()
            .position(|c| c.rel_path.ends_with("src/lib.rs") || c.rel_path == Path::new("lib.rs"))
        {
            // hyphenated package names appear underscored in code
            stem_files.entry(pkg.replace('-', "_")).or_default().push(i);
        }
    }

    // (from, to) -> symbols
    let mut edges: BTreeMap<(usize, usize), BTreeSet<String>> = BTreeMap::new();
    let mut ambiguous: BTreeSet<String> = BTreeSet::new();
    let mut excluded: BTreeSet<String> = BTreeSet::new();

    // pass 1: import edges (covering type-only dependencies the call map
    // cannot see) and, per file, which files each bound name came from
    let mut imports_of: Vec<BTreeMap<&str, BTreeSet<usize>>> = Vec::new();
    for (a, c) in map.caches.iter().enumerate() {
        let mut imported: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
        for imp in &c.imports {
            for seg in path_segs(&imp.module) {
                let Some(files) = stem_files.get(seg) else { continue };
                for &b in files {
                    if b == a {
                        continue;
                    }
                    let syms = edges.entry((a, b)).or_default();
                    if imp.names.is_empty() {
                        syms.insert(seg.to_string());
                        // an import that binds no names still makes a whole
                        // file available
                        for f in &map.caches[b].funcs {
                            imported.entry(f.name.as_str()).or_default().insert(b);
                        }
                    }
                    for n in &imp.names {
                        syms.insert(n.clone());
                        imported.entry(n).or_default().insert(b);
                    }
                }
            }
            // bound names that themselves name a module file
            // (`use crate::{scan, render}`, `from pkg import helpers`)
            for n in &imp.names {
                let Some(files) = stem_files.get(n.as_str()) else { continue };
                for &b in files {
                    if b == a {
                        continue;
                    }
                    edges.entry((a, b)).or_default().insert(n.clone());
                    imported.entry(n).or_default().insert(b);
                }
            }
        }
        imports_of.push(imported);
    }

    // pass 2: call edges with evidence
    for (a, c) in map.caches.iter().enumerate() {
        let imported = &imports_of[a];
        for call in &c.calls {
            let Some(files) = defs.get(call.name.as_str()) else { continue };
            if files.contains(&a) {
                continue; // resolves locally
            }
            let qual_segs: Vec<&str> = call
                .qualifier
                .as_deref()
                .map(|q| path_segs(q).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let evidenced: Vec<usize> = files
                .iter()
                .copied()
                .filter(|&b| {
                    // the qualifier names the target module directly
                    let by_qualifier = qual_segs.contains(&stems[b]);
                    let name_imported = |n: &str| imported.get(n).is_some_and(|s| s.contains(&b));
                    // the callee (or the type/module it hangs off) is imported
                    // from the target file
                    let by_import =
                        name_imported(&call.name) || qual_segs.iter().any(|s| name_imported(s));
                    // the qualifier names a facade that re-exports the callee
                    // from the target file (`codecache::scan(..)` where lib.rs
                    // does `pub use scan::scan`)
                    let by_reexport = qual_segs.iter().any(|seg| {
                        stem_files.get(*seg).is_some_and(|fs| {
                            fs.iter().any(|&f| {
                                f != b
                                    && imports_of[f]
                                        .get(call.name.as_str())
                                        .is_some_and(|s| s.contains(&b))
                            })
                        })
                    });
                    by_qualifier || by_import || by_reexport
                })
                .collect();
            match evidenced[..] {
                [] => {
                    excluded.insert(call.name.clone());
                }
                [b] => {
                    edges.entry((a, b)).or_default().insert(call.name.clone());
                }
                _ => {
                    ambiguous.insert(call.name.clone());
                }
            }
        }
    }

    let edge_json = |(&(a, b), symbols): (&(usize, usize), &BTreeSet<String>)| {
        json!({
            "from": map.path_of(&map.caches[a]),
            "to": map.path_of(&map.caches[b]),
            "symbols": symbols.iter().take(EDGE_SYMBOL_CAP).collect::<Vec<_>>(),
        })
    };

    match file {
        None => Ok(json!({
            "files": map.caches.len(),
            "edges": edges.iter().map(edge_json).collect::<Vec<_>>(),
            // declared external packages
            "external": map.externals.iter().map(ExternalDep::json).collect::<Vec<_>>(),
            "ambiguous_symbols": ambiguous.iter().take(50).collect::<Vec<_>>(),
            // call names that matched a definition elsewhere but lacked
            // qualifier/import evidence - surfaced so exclusions are auditable
            "excluded_symbols": excluded.iter().take(50).collect::<Vec<_>>(),
        })),
        Some(key) => {
            let target = map.find_file(key)?;
            let idx = map
                .caches
                .iter()
                .position(|c| std::ptr::eq(c, target))
                .unwrap_or_default();
            let depends_on: Vec<Value> = edges
                .iter()
                .filter(|((a, _), _)| *a == idx)
                .map(edge_json)
                .collect();
            let depended_on_by: Vec<Value> = edges
                .iter()
                .filter(|((_, b), _)| *b == idx)
                .map(edge_json)
                .collect();
            Ok(json!({
                "file": map.path_of(target),
                "depends_on": depends_on,
                "depended_on_by": depended_on_by,
            }))
        }
    }
}

pub(super) fn q_file(map: &MapState, key: &str) -> Result<Value, String> {
    let c = map.find_file(key)?;
    Ok(json!({
        "path": map.path_of(c),
        "language": c.language.as_str(),
        "cache_name": c.cache_name,
        "consts": c.consts.iter().map(|k| json!({
            "line": k.line, "name": k.name, "type": k.ty,
        })).collect::<Vec<_>>(),
        "funcs": c.funcs.iter().map(|f| json!({
            "line": f.line, "col": f.col, "name": f.name, "ret": f.ret,
            "doc": f.comment, "span": [f.start_line, f.end_line],
            // the raw count and the 1-10 band it falls in
            "complexity": f.metrics.complexity(),
            "complexity_score": f.metrics.complexity_score(),
            "branches": f.metrics.branches,
            "loop_depth": f.metrics.max_loop_depth(),
            "body_lines": f.metrics.body_lines,
        })).collect::<Vec<_>>(),
        "refs": c.refs.iter().map(|r| json!({
            "caller": r.caller, "call_line": r.call_line,
            "target": r.target_name, "target_line": r.target_line,
            // one of several same-named definitions the call may reach
            "ambiguous": r.ambiguous,
        })).collect::<Vec<_>>(),
        "notes": c.notes.iter().map(|n| json!({
            "line": n.line, "text": n.text,
        })).collect::<Vec<_>>(),
        // a file that defines nothing may still declare the shape of everything
        // around it
        "modules": c.modules,
        "imports": c.imports.iter().map(|i| json!({
            "line": i.line, "module": i.module, "names": i.names,
            "reexport": i.reexport,
        })).collect::<Vec<_>>(),
        "markdown": render::render_file(c, &map.ts),
    }))
}

pub(super) fn q_notes(map: &MapState, marker: Option<&str>) -> Value {
    let want = marker.map(|m| m.trim().to_ascii_uppercase());
    let mut notes = Vec::new();
    for c in &map.caches {
        let path = map.path_of(c);
        for n in &c.notes {
            let keep = match &want {
                Some(m) => n.text.to_ascii_uppercase().contains(m),
                None => true,
            };
            if keep {
                notes.push(json!({"file": path, "line": n.line, "text": n.text}));
            }
        }
    }
    json!({"count": notes.len(), "marker": marker, "notes": notes})
}
