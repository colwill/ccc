use super::*;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(super) fn frag_err(msg: &str) -> String {
    format!(r#"<p class="text-amber-400 text-xs">{}</p>"#, esc(msg))
}

pub(super) fn frag_health(map: &MapState) -> String {
    format!(
        r#"<span class="text-emerald-400">●</span> <span class="text-slate-400">{} files · {}</span>"#,
        map.caches.len(),
        esc(&map.ts),
    )
}

// `file:line` code location chip
fn frag_loc(file: &str, line: u64) -> String {
    format!(
        r#"<code class="px-1 py-0.5 rounded bg-slate-800 text-slate-300 text-xs">{}:{}</code>"#,
        esc(file),
        line
    )
}

pub(super) fn frag_find(v: &Value) -> String {
    let results = v["results"].as_array().cloned().unwrap_or_default();
    if results.is_empty() {
        return frag_err(&format!("no matches for \"{}\"", v["query"].as_str().unwrap_or("")));
    }
    let rows: String = results
        .iter()
        .map(|r| {
            let name = r["name"].as_str().or(r["text"].as_str()).unwrap_or("");
            let ret = r["ret"].as_str().map(|t| format!(":{t}")).unwrap_or_default();
            let doc = r["doc"].as_str().unwrap_or("");
            format!(
                r#"<div class="flex flex-wrap items-baseline gap-2 py-0.5">{}<span class="text-xs text-slate-500">{}</span><span class="font-mono text-slate-200 text-xs">{}{}</span><span class="text-xs text-slate-500 truncate">{}</span></div>"#,
                frag_loc(r["file"].as_str().unwrap_or(""), r["line"].as_u64().unwrap_or(0)),
                esc(r["kind"].as_str().unwrap_or("")),
                esc(name),
                esc(&ret),
                esc(doc),
            )
        })
        .collect();
    format!(
        r#"<p class="text-xs text-slate-500 mb-1">{} match(es){}</p><div class="max-h-64 overflow-y-auto">{}</div>"#,
        v["count"].as_u64().unwrap_or(0),
        if v["truncated"].as_bool().unwrap_or(false) { " (truncated)" } else { "" },
        rows
    )
}

pub(super) fn frag_references(v: &Value) -> String {
    let defs = v["definitions"].as_array().cloned().unwrap_or_default();
    let refs = v["references"].as_array().cloned().unwrap_or_default();
    let def_rows: String = defs
        .iter()
        .map(|d| {
            format!(
                r#"<div class="py-0.5">defined {} <span class="text-xs text-slate-500">{}</span></div>"#,
                frag_loc(d["file"].as_str().unwrap_or(""), d["line"].as_u64().unwrap_or(0)),
                esc(d["doc"].as_str().unwrap_or("")),
            )
        })
        .collect();
    let ref_rows: String = refs
        .iter()
        .map(|r| {
            let test = if r["test_ctx"].as_bool().unwrap_or(false) {
                r#" <span class="text-emerald-400 text-xs">test</span>"#
            } else {
                ""
            };
            format!(
                r#"<div class="py-0.5">{} <span class="font-mono text-xs text-slate-400">{}</span>{}</div>"#,
                frag_loc(r["file"].as_str().unwrap_or(""), r["line"].as_u64().unwrap_or(0)),
                esc(r["caller"].as_str().unwrap_or("")),
                test,
            )
        })
        .collect();
    // a miss carries its own next step, so the panel never dead-ends
    let suggestions = jarr(v, "suggestions");
    let hint = if suggestions.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = suggestions
            .iter()
            .map(|s| esc(&format!("{} ({})", jstr(s, "name"), jstr(s, "kind"))))
            .collect();
        format!(
            r#"<p class="text-xs text-amber-400 mt-1">nearest indexed names: {}</p>"#,
            names.join(", ")
        )
    };
    format!(
        r#"<p class="text-xs text-slate-500 mb-1">{} definition(s), {} reference(s)</p><div class="max-h-64 overflow-y-auto">{}{}</div>{}"#,
        defs.len(),
        v["counts"]["references"].as_u64().unwrap_or(0),
        def_rows,
        ref_rows,
        hint
    )
}

pub(super) fn frag_dependencies(v: &Value) -> String {
    let list = |edges: &[Value], arrow: &str| -> String {
        edges
            .iter()
            .map(|e| {
                let other = e[arrow].as_str().unwrap_or("");
                let symbols: String = e["symbols"]
                    .as_array()
                    .map(|s| {
                        s.iter()
                            .filter_map(|x| x.as_str())
                            .map(|x| format!(r#"<code class="px-1 rounded bg-slate-800 text-xs">{}</code>"#, esc(x)))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                format!(
                    r#"<div class="py-0.5 font-mono text-xs text-slate-300">{} {}</div>"#,
                    esc(other),
                    symbols
                )
            })
            .collect()
    };
    if let Some(file) = v["file"].as_str() {
        let on = v["depends_on"].as_array().cloned().unwrap_or_default();
        let by = v["depended_on_by"].as_array().cloned().unwrap_or_default();
        format!(
            r#"<p class="text-xs text-slate-500 mb-1">{}</p><div class="max-h-64 overflow-y-auto"><div class="text-xs text-slate-400 mt-1">depends on ({})</div>{}<div class="text-xs text-slate-400 mt-2">depended on by ({})</div>{}</div>"#,
            esc(file),
            on.len(),
            list(&on, "to"),
            by.len(),
            list(&by, "from"),
        )
    } else {
        let edges = v["edges"].as_array().cloned().unwrap_or_default();
        if edges.is_empty() {
            return frag_err("no cross-file edges resolved");
        }
        let rows: String = edges
            .iter()
            .map(|e| {
                format!(
                    r#"<div class="py-0.5 font-mono text-xs text-slate-300">{} <span class="text-slate-600">→</span> {}</div>"#,
                    esc(e["from"].as_str().unwrap_or("")),
                    esc(e["to"].as_str().unwrap_or("")),
                )
            })
            .collect();
        format!(
            r#"<p class="text-xs text-slate-500 mb-1">{} edge(s)</p><div class="max-h-64 overflow-y-auto">{}</div>"#,
            edges.len(),
            rows
        )
    }
}
