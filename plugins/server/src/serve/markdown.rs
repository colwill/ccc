use super::*;

pub(super) fn jstr(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

pub(super) fn jnum(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
}

pub(super) fn jbool(v: &Value, k: &str) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
}

pub(super) fn jarr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k)
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default()
}

// comma-joined string array (`symbols`, `ambiguous_symbols`, ...)
pub(super) fn jnames(v: &Value, k: &str) -> String {
    jarr(v, k)
        .iter()
        .filter_map(|x| x.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

// a section body, or `(none)` when empty
pub(super) fn md_section(out: &mut String, title: &str, body: &str) {
    out.push_str(&format!("\n## {title}\n"));
    out.push_str(if body.is_empty() { "(none)\n" } else { body });
}

// one map hit - covers every kind `find` and `references` emit (func, const,
// "note", call, use), printing only the fields that kind carries
fn md_hit(r: &Value) -> String {
    let mut line = format!("{}:{}", jstr(r, "file"), jnum(r, "line"));
    if let Some(col) = r.get("col").and_then(|x| x.as_i64()) {
        line.push_str(&format!(":{col}"));
    }
    line.push_str(&format!(" {}", jstr(r, "kind")));
    let name = jstr(r, "name");
    if !name.is_empty() {
        line.push_str(&format!(" {name}"));
    }
    if let Some(ty) = r.get("type").and_then(|x| x.as_str()) {
        line.push_str(&format!(": {ty}"));
    }
    if let Some(ret) = r.get("ret").and_then(|x| x.as_str()) {
        line.push_str(&format!(" -> {ret}"));
    }
    if let Some(module) = r.get("module").and_then(|x| x.as_str()) {
        line.push_str(&format!(" {module}"));
        let names = jnames(r, "names");
        if !names.is_empty() {
            line.push_str(&format!(" ({names})"));
        }
    }
    if let Some(span) = r.get("span").and_then(|x| x.as_array()) {
        if let [a, b] = &span[..] {
            line.push_str(&format!(" span {a}-{b}"));
        }
    }
    // the type a method hangs off - the evidence a qualified lookup narrows on
    if let Some(owner) = r.get("owner").and_then(|x| x.as_str()) {
        line.push_str(&format!(" owner={owner}"));
    }
    if let Some(q) = r.get("qualifier").and_then(|x| x.as_str()) {
        line.push_str(&format!(" qualifier={q}"));
    }
    let caller = jstr(r, "caller");
    if !caller.is_empty() {
        line.push_str(&format!(" in {caller}"));
    }
    if jbool(r, "test_ctx") {
        line.push_str(" (test)");
    }
    let text = jstr(r, "text");
    if !text.is_empty() {
        line.push_str(&format!(" {text}"));
    }
    if let Some(doc) = r.get("doc").and_then(|x| x.as_str()) {
        line.push_str(&format!(" - {doc}"));
    }
    line.push('\n');
    line
}

// What one `index` answer may spend, in rendered lines. Every file the filter
// selects is named, in path order; the ceiling only decides how many of them fit
// in one page. Nothing is ever summarised away - a row always stands for exactly
// one file, so a caller can act on what it says without having to ask whether
// this row is a file or a directory standing in for forty of them.
//
// Counted in lines rather than bytes because that is the thing the caller is
// actually rationing. Path length does not change the verdict: 900 files under
// `cmd/` and 900 under `packages/api/src/main/java/com/acme/` are the same 900
// lines to read past, whatever they cost to print.
pub(super) const INDEX_LINE_CEILING: usize = 1_000;

// The page a caller gets without asking for one. Equal to the ceiling: paging is
// a backstop for output past it, not the normal way to read an index.
pub(super) const INDEX_DEFAULT_ROWS: usize = INDEX_LINE_CEILING;

// one page of rows, plus the line accounting for whatever sits outside it. `structure` adds the
// two file-shape columns; it is off where every file would report zero for both.
fn md_index_rows(out: &mut String, rows: &[[String; 8]], page: &Page, structure: bool) {
    let (window, note) = page.window(rows);
    let (extra_head, extra_rule) = if structure {
        (" mods | exp |", "---|---|")
    } else {
        ("", "")
    };
    out.push_str(&format!(
        "| file | lang | funcs | consts | refs | notes |{extra_head}\n\
         |---|---|---|---|---|---|{extra_rule}\n"
    ));
    for r in window {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |",
            r[0], r[1], r[2], r[3], r[4], r[5]
        ));
        if structure {
            out.push_str(&format!(" {} | {} |", r[6], r[7]));
        }
        out.push('\n');
    }
    if !note.is_empty() {
        out.push_str(&note);
    }
}

pub(super) fn md_index(v: &Value, page: &Page) -> String {
    let t = v.get("totals").cloned().unwrap_or_default();
    let files = jarr(v, "files");
    // the totals line is always exact and always the whole filtered set, however
    // many of its rows this page has room for
    let structure = jnum(&t, "mods") > 0 || jnum(&t, "exports") > 0;
    let mut out = format!(
        "# {} - {} files (generated {})\n{} funcs, {} consts, {} refs, {} notes{}\n",
        jstr(v, "root"),
        jnum(&t, "files"),
        jstr(v, "generated"),
        jnum(&t, "funcs"),
        jnum(&t, "consts"),
        jnum(&t, "refs"),
        jnum(&t, "notes"),
        if structure {
            format!(
                ", {} mods, {} re-exports",
                jnum(&t, "mods"),
                jnum(&t, "exports")
            )
        } else {
            String::new()
        },
    );
    if let Some(f) = v.get("filter").and_then(|x| x.as_str()) {
        out.push_str(&format!(
            "filtered to `{f}` - {} of {} mapped files\n",
            files.len(),
            jnum(v, "project_files"),
        ));
    }
    if jbool(v, "ignore_skip") {
        out.push_str("`ccc:skip` is ignored (--ignore-skip): code it marks is mapped like the rest\n");
    }
    let withdrawn = jnames(v, "withdrawn");
    if !withdrawn.is_empty() {
        out.push_str(&format!(
            "withdrawn by `ccc:skip`, so not in the rows below: {withdrawn}\n"
        ));
    }
    out.push('\n');
    if files.is_empty() {
        out.push_str("no mapped files here\n");
        let avail = jnames(v, "available");
        if !avail.is_empty() {
            out.push_str(&format!("the map holds: {avail}\n"));
        }
        return out;
    }

    let row = |f: &Value| {
        [
            jstr(f, "path"),
            jstr(f, "language"),
            jnum(f, "funcs").to_string(),
            jnum(f, "consts").to_string(),
            jnum(f, "refs").to_string(),
            jnum(f, "notes").to_string(),
            jnum(f, "mods").to_string(),
            jnum(f, "exports").to_string(),
        ]
    };
    // What the ceiling has left for rows. The header already in `out` is charged
    // against it, as are the table's own two header lines and the count line
    // below it - the limit is on the answer, not on the part of it that happens
    // to be rows. When the listing will not fit, the two lines telling the caller
    // how to narrow it come out of the same budget.
    let spent = out.lines().count() + 3;
    let fits = files.len() <= INDEX_LINE_CEILING.saturating_sub(spent);
    let row_budget = INDEX_LINE_CEILING.saturating_sub(if fits { spent } else { spent + 2 });

    // Listed in path order, one row per file, always. A row that stood for a
    // whole directory would be cheaper, but it answers a question nobody asked:
    // the caller wants to know where something lives, and a subtree summary can
    // only tell them where to ask again. Path order is what makes `offset`
    // worth paging through - it walks the project - and `path` is there for
    // narrowing to the part that matters.
    let capped = Page {
        offset: page.offset,
        limit: page.limit.min(row_budget.max(1)),
    };
    // sorted here rather than assumed: `offset` only means "carry on from where
    // the last page stopped" if the order is a property of the answer, not of
    // whatever order the map happened to be built in
    let mut ordered: Vec<&Value> = files.iter().collect();
    ordered.sort_by_key(|f| jstr(f, "path"));
    let rows: Vec<[String; 8]> = ordered.into_iter().map(row).collect();
    md_index_rows(&mut out, &rows, &capped, structure);
    if !fits {
        out.push_str(&format!(
            "\nlisted in path order, one row per file, {} in total. Pass `path` \
             (e.g. `{}`) to narrow to one subtree rather than paging the whole tree.\n",
            files.len(),
            files
                .first()
                .map(|f| jstr(f, "path"))
                .and_then(|p| p.rsplit_once('/').map(|(dir, _)| dir.to_string()))
                .unwrap_or_else(|| "src".into()),
        ));
    }
    out
}

pub(super) fn md_dependencies(v: &Value) -> String {
    let edges = |key: &str| -> String {
        jarr(v, key)
            .iter()
            .map(|e| {
                format!(
                    "{} -> {}: {}\n",
                    jstr(e, "from"),
                    jstr(e, "to"),
                    jnames(e, "symbols")
                )
            })
            .collect()
    };
    // per-file shape carries `file`; the whole-project shape carries `edges`
    if v.get("file").is_some() {
        let mut out = format!("# dependencies for {}\n", jstr(v, "file"));
        md_section(&mut out, "depends on", &edges("depends_on"));
        md_section(&mut out, "depended on by", &edges("depended_on_by"));
        return out;
    }
    let mut out = format!(
        "# dependencies - {} files, {} edges\n\n{}",
        jnum(v, "files"),
        jarr(v, "edges").len(),
        edges("edges"),
    );
    let external = jarr(v, "external");
    if !external.is_empty() {
        let by_manifest: BTreeSet<String> =
            external.iter().map(|d| jstr(d, "manifest")).collect();
        out.push_str(&format!(
            "\n## declared dependencies ({}) - from {}\n",
            external.len(),
            by_manifest.into_iter().collect::<Vec<_>>().join(", "),
        ));
        for d in &external {
            let version = match d.get("version").and_then(|x| x.as_str()) {
                Some(v) => format!(" {v}"),
                None => String::new(),
            };
            out.push_str(&format!(
                "{}{version} ({})\n",
                jstr(d, "name"),
                jstr(d, "kind")
            ));
        }
    }
    let ambiguous = jnames(v, "ambiguous_symbols");
    if !ambiguous.is_empty() {
        out.push_str(&format!(
            "\nambiguous (defined in more than one file, no evidence to pick one): {ambiguous}\n"
        ));
    }
    let excluded = jnames(v, "excluded_symbols");
    if !excluded.is_empty() {
        out.push_str(&format!(
            "\nexcluded (name matches a definition elsewhere, but the call site \
             neither qualifies it nor imports it): {excluded}\n"
        ));
    }
    out
}

pub(super) fn md_find(v: &Value) -> String {
    let shown = jarr(v, "results");
    let mut out = format!(
        "# find \"{}\" (kind {}) - {} result(s){}\n\n",
        jstr(v, "query"),
        jstr(v, "kind"),
        jnum(v, "count"),
        if jbool(v, "truncated") {
            format!(", showing {}", shown.len())
        } else {
            String::new()
        },
    );
    for r in &shown {
        out.push_str(&md_hit(r));
    }
    out.push_str(&md_miss(v));
    out
}

// What a zero-hit answer owes the caller: the kinds it covered, the nearest names, and a next step.
// A bare "not found" reads as "stop" and cannot be told apart from "this kind is not indexed".
fn md_miss(v: &Value) -> String {
    if !jbool(v, "miss") {
        return String::new();
    }
    let suggestions = jarr(v, "suggestions");
    let mut out = format!("\nsearched kinds: {}\n", jnames(v, "searched"));
    let withdrawn_hits = v.get("withdrawn").map_or(0, |w| jnum(w, "match_count"));
    // the verdict on the qualifier
    if let Some(q) = v.get("qualifier").and_then(|x| x.as_str()) {
        let sites = jnum(v, "qualifier_sites");
        let declared = v.get("external_dependency").map(|dep| {
            format!(
                "declared as a dependency ({} in {})",
                jstr(dep, "kind"),
                jstr(dep, "manifest")
            )
        });
        if sites > 0 {
            out.push_str(&format!(
                "`{q}` itself IS used: {sites} site(s) in the map ({}){}. \
                 This symbol is not indexed under it - the module is in use, so do \
                 not read this miss as the module being unused.\n",
                jnames(v, "qualifier_examples"),
                declared.map(|d| format!(", and {d}")).unwrap_or_default(),
            ));
        } else if let Some(d) = declared {
            out.push_str(&format!(
                "`{q}` is {d}, but no call, use or import site in the map names it. \
                 A dependency declared and never referenced is worth checking by hand.\n"
            ));
        } else if withdrawn_hits > 0 {
            out.push_str(&format!(
                "`{q}` is named by no site in the map and declared in no manifest - \
                 but code `ccc:skip` withdrew names it below, so this is not evidence \
                 of absence.\n"
            ));
        } else {
            out.push_str(&format!(
                "`{q}` is named by no site in the map and declared in no manifest. \
                 Imports are indexed, so this is evidence of absence, not a gap in \
                 coverage - safe to conclude the project does not use it.\n"
            ));
        }
    }
    if !suggestions.is_empty() {
        let names: Vec<String> = suggestions
            .iter()
            .map(|s| format!("{} ({}, {})", jstr(s, "name"), jstr(s, "kind"), jstr(s, "file")))
            .collect();
        out.push_str(&format!("nearest indexed names: {}\n", names.join("; ")));
    }
    out.push_str(&md_withdrawn(v));
    out.push_str(if withdrawn_hits > 0 {
        "next: read the withdrawn lines above - real source the map does not index.\n"
    } else {
        "next: `dependencies` for file-level edges, or text search for string \
         literals and config.\n"
    });
    out
}

// Code `ccc:skip` withdrew is unindexed, not absent: an answer only rules it
// out once it has been searched as text too, so it shows what that found.
fn md_withdrawn(v: &Value) -> String {
    let Some(w) = v.get("withdrawn") else {
        return String::new();
    };
    let files = jnames(w, "files");
    let funcs: i64 = jarr(w, "functions").iter().map(|f| jnum(f, "spans")).sum();
    let scope = match (files.is_empty(), funcs) {
        (true, n) => format!("{n} withdrawn function(s)"),
        (false, 0) => format!("withdrawn file(s): {files}"),
        (false, n) => format!("withdrawn file(s): {files}; {n} withdrawn function(s)"),
    };
    let matches = jarr(w, "matches");
    if matches.is_empty() {
        return format!("not in code `ccc:skip` withdrew either - searched as text ({scope})\n");
    }
    let total = jnum(w, "match_count");
    let mut out = format!(
        "\n## in code `ccc:skip` withdrew - {total} text match(es)\n\
         not indexed ({scope}): source lines, not resolved sites - open the file to \
         confirm each\n"
    );
    for m in &matches {
        out.push_str(&format!("{}:{} `{}`\n", jstr(m, "file"), jnum(m, "line"), jstr(m, "text")));
    }
    let shown = matches.len() as i64;
    if total > shown {
        out.push_str(&format!("... and {} more\n", total - shown));
    }
    out
}

pub(super) fn md_references(v: &Value) -> String {
    let counts = v.get("counts").cloned().unwrap_or_default();
    let mut out = format!(
        "# references {} - {} definition(s), {} reference(s){}\n",
        jstr(v, "symbol"),
        jnum(&counts, "definitions"),
        jnum(&counts, "references"),
        if jbool(v, "truncated") {
            format!(", showing {}", jarr(v, "references").len())
        } else {
            String::new()
        },
    );
    let hits = |key: &str| -> String { jarr(v, key).iter().map(md_hit).collect() };
    md_section(&mut out, "definitions", &hits("definitions"));
    // printed before the references because it changes what they mean
    let exported = jarr(v, "exported_as");
    if !exported.is_empty() {
        out.push_str(&format!(
            "\n## published as\nreachable outside this crate under {} - \
             renaming it is a breaking change.\n",
            if exported.len() == 1 { "this path" } else { "these paths" },
        ));
        for e in &exported {
            out.push_str(&format!(
                "{} (from {}, at {})\n",
                jstr(e, "path"),
                jstr(e, "from"),
                jstr(e, "at"),
            ));
        }
    }
    md_section(&mut out, "references", &hits("references"));
    for rpc in jarr(v, "rpcs") {
        let schema = rpc.get("schema").cloned().unwrap_or_default();
        out.push_str(&format!(
            "\n## rpc {}\ndeclared at {}:{}{}\n",
            jstr(&rpc, "key"),
            jstr(&schema, "file"),
            jnum(&schema, "line"),
            if jbool(&schema, "in_project") { "" } else { " (schema from map.json contracts)" },
        ));
        let row = |r: &Value, what: &str| {
            format!(
                "{}:{} {} [{}, {}]{}\n",
                jstr(r, "file"),
                jnum(r, "line"),
                jstr(r, what),
                jstr(r, "language"),
                jstr(r, "evidence"),
                if jbool(r, "test_ctx") { " (test)" } else { "" },
            )
        };
        let handlers: String = jarr(&rpc, "handlers").iter().map(|h| row(h, "function")).collect();
        let callers: String = jarr(&rpc, "callers").iter().map(|c| row(c, "caller")).collect();
        md_section(&mut out, "handlers", &handlers);
        md_section(&mut out, "callers", &callers);
    }
    let name_only = hits("name_only_matches");
    if !name_only.is_empty() {
        out.push_str(&format!(
            "\n## definitions sharing the name only\n\
             `{}` does not name any of these - not their file, not their owning \
             type - so they are not this symbol.\n{name_only}",
            jstr(v, "qualifier"),
        ));
    }
    // a miss renders withdrawn code inside its own verdict
    if !jbool(v, "miss") {
        out.push_str(&md_withdrawn(v));
    }
    out.push_str(&md_miss(v));
    out
}

pub(super) fn md_notes(v: &Value) -> String {
    let marker = jstr(v, "marker");
    let mut out = format!(
        "# notes{} - {}\n\n",
        if marker.is_empty() {
            String::new()
        } else {
            format!(" ({marker})")
        },
        jnum(v, "count"),
    );
    for x in jarr(v, "notes") {
        out.push_str(&format!(
            "{}:{} {}\n",
            jstr(&x, "file"),
            jnum(&x, "line"),
            jstr(&x, "text")
        ));
    }
    out
}

// the structured half of a `file` result: spans and the intra-file call graph,
// without the rendered markdown that restates them
pub(super) fn md_file_structured(v: &Value) -> String {
    let mut out = format!(
        "# {} ({})\ncache entry: {}\n",
        jstr(v, "path"),
        jstr(v, "language"),
        jstr(v, "cache_name"),
    );
    let consts: String = jarr(v, "consts")
        .iter()
        .map(|k| {
            format!(
                "{} {}{}\n",
                jnum(k, "line"),
                jstr(k, "name"),
                k.get("type")
                    .and_then(|t| t.as_str())
                    .map(|t| format!(": {t}"))
                    .unwrap_or_default(),
            )
        })
        .collect();
    let funcs: String = jarr(v, "funcs")
        .iter()
        .map(|f| {
            let mut l = format!("{}:{} {}", jnum(f, "line"), jnum(f, "col"), jstr(f, "name"));
            if let Some(ret) = f.get("ret").and_then(|x| x.as_str()) {
                l.push_str(&format!(" -> {ret}"));
            }
            if let Some(span) = f.get("span").and_then(|x| x.as_array()) {
                if let [a, b] = &span[..] {
                    l.push_str(&format!(" span {a}-{b}"));
                }
            }
            if let Some(doc) = f.get("doc").and_then(|x| x.as_str()) {
                l.push_str(&format!(" - {doc}"));
            }
            l.push('\n');
            l
        })
        .collect();
    let refs: String = jarr(v, "refs")
        .iter()
        .map(|r| {
            format!(
                "{} {} -> {}:{}\n",
                jnum(r, "call_line"),
                jstr(r, "caller"),
                jstr(r, "target"),
                jnum(r, "target_line"),
            )
        })
        .collect();
    let notes: String = jarr(v, "notes")
        .iter()
        .map(|n| format!("{} {}\n", jnum(n, "line"), jstr(n, "text")))
        .collect();
    let modules = jarr(v, "modules")
        .iter()
        .filter_map(|m| m.as_str().map(str::to_string))
        .collect::<Vec<_>>()
        .join(", ");
    let modules = if modules.is_empty() {
        String::new()
    } else {
        format!("{modules}\n")
    };
    // re-exports first and marked: they are this file's public surface, where a
    // plain `use` is only what it needed to do its own job
    let imports: String = jarr(v, "imports")
        .iter()
        .map(|i| {
            let names = jnames(i, "names");
            format!(
                "{} {}{}{}\n",
                jnum(i, "line"),
                if jbool(i, "reexport") { "pub " } else { "" },
                jstr(i, "module"),
                if names.is_empty() {
                    String::new()
                } else {
                    format!(" ({names})")
                },
            )
        })
        .collect();
    md_section(&mut out, "modules declared", &modules);
    md_section(&mut out, "consts (line name: type)", &consts);
    md_section(&mut out, "funcs (line:col name -> ret)", &funcs);
    md_section(&mut out, "calls (line caller -> target:line)", &refs);
    md_section(&mut out, "imports (line [pub] module (names))", &imports);
    md_section(&mut out, "notes (line text)", &notes);
    out
}

// The analysis sections are large - `test_targets` alone runs to six figures of
// JSON on a medium repo. Handing an agent a silently truncated list is the
// failure mode to avoid: it reads as "that was everything". So every
// list-shaped tool takes the same window and always says what it left out.
#[derive(Clone, Copy)]
pub(super) struct Page {
    pub(super) offset: usize,
    pub(super) limit: usize,
}

impl Page {
    pub(super) fn from(args: &Value, default_limit: usize) -> Page {
        let n = |k: &str, d: usize| {
            args.get(k)
                .and_then(|v| v.as_u64())
                .map(|v| v as usize)
                .unwrap_or(d)
        };
        Page {
            offset: n("offset", 0),
            limit: n("limit", default_limit).clamp(1, default_limit.max(500)),
        }
    }

    // the window, plus the line that accounts for everything outside it
    pub(super) fn apply<'a>(&self, items: &'a [Value]) -> (&'a [Value], String) {
        self.window(items)
    }

    pub(super) fn window<'a, T>(&self, items: &'a [T]) -> (&'a [T], String) {
        let total = items.len();
        let start = self.offset.min(total);
        let end = (start + self.limit).min(total);
        let window = &items[start..end];
        let note = if total == 0 {
            String::new()
        } else if start == 0 && end == total {
            format!("({total} total)\n")
        } else {
            let more = if end < total {
                format!(", pass offset={end} for the next page")
            } else {
                String::new()
            };
            format!("(showing {}-{end} of {total}{more})\n", start + 1)
        };
        (window, note)
    }
}
