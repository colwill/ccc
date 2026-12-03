use super::confine::{lines_stable, put, text_of};
use super::lines::{in_style, indent_at, line_end, line_start, quote, reindent, removal, row_start, splice, starts_line, Splice};
use super::names::{by_path, definitions, kind_at, parse_skip, substitute, tied, valid_ident};
use super::sweep::{sweep, Hit};
use super::syntax::{call_statement, definition, idents, import_statement, kind_on_row, lead_row, parsed, site_toks};
use super::{section, staged, Changeset, Ctx, Outcome, ResultSet, Site, Stage, Store, LIST_CAP};
use std::collections::{BTreeMap, BTreeSet};

// renames every identifier a handle points at, then follows each name to the rest of its symbol
pub fn rename(ctx: &Ctx, store: &mut Store, result: &str, to: &str, stage: &Stage) -> Result<Outcome, String> {
    let rs = store.result(result)?;
    usable(&rs)?;
    let to = to.trim();
    if to.is_empty() {
        return Err("`to` is empty".into());
    }
    if rs.exact && !valid_ident(to) {
        return Err(format!("`{to}` is not an identifier"));
    }
    let skip = parse_skip(&stage.skip)?;
    staged(ctx, store, stage, |ctx, store, cs| rename_into(ctx, store, cs, &rs, to, &skip))
}

fn usable(rs: &ResultSet) -> Result<(), String> {
    if rs.truncated {
        return Err(format!(
            "handle `{}` was capped and does not hold every site - narrow the lookup (`kind`, a qualifier, a longer name) and use the new handle",
            rs.id
        ));
    }
    if rs.sites.is_empty() {
        return Err(format!("handle `{}` holds no sites", rs.id));
    }
    Ok(())
}

fn rename_into(
    ctx: &Ctx,
    store: &mut Store,
    cs: &mut Changeset,
    rs: &ResultSet,
    to: &str,
    skip: &BTreeSet<(String, usize)>,
) -> Result<String, String> {
    // what each site's identifier becomes
    let mut renames: BTreeMap<String, String> = BTreeMap::new();
    let mut site_lines: BTreeSet<(String, usize)> = BTreeSet::new();
    let mut unmatched: Vec<String> = Vec::new();
    for (path, sites) in by_path(&rs.sites) {
        let sites: Vec<&Site> = sites
            .into_iter()
            .filter(|s| s.kind != "note" && !skip.contains(&(s.path.clone(), s.line)))
            .collect();
        if sites.is_empty() {
            continue;
        }
        lines_stable(cs, &path)?;
        let Some(text) = text_of(ctx.root, cs, &path)? else {
            unmatched.push(format!("{path} - the file no longer exists"));
            continue;
        };
        let (_, tree) = parsed(&path, &text)?;
        let toks = idents(&tree, &text, &|t| {
            rs.matches(t) || sites.iter().any(|s| s.name.as_deref() == Some(t))
        });
        for s in &sites {
            let found = site_toks(&toks, s, rs);
            if found.is_empty() {
                unmatched.push(format!("{path}:{} `{}`", s.line, quote(&text, s.line)));
                continue;
            }
            site_lines.insert((path.clone(), s.line));
            for t in found {
                let new = if rs.exact { to.to_string() } else { substitute(&t.text, &rs.pattern, to) };
                renames.insert(t.text.clone(), new);
            }
        }
    }
    renames.retain(|old, new| old != new);
    if renames.is_empty() {
        return Err(format!(
            "nothing to rename - no site of `{}` carries an identifier that `{to}` changes",
            rs.id
        ));
    }
    if let Some(bad) = renames.values().find(|n| !valid_ident(n)) {
        return Err(format!("`{bad}` is not an identifier"));
    }

    // per name, whether it is safe to follow it through the files the map ties to it
    let mut follow: BTreeMap<String, (BTreeSet<String>, bool)> = BTreeMap::new();
    let mut why_not: BTreeMap<String, String> = BTreeMap::new();
    for old in renames.keys() {
        let defs = definitions(ctx.caches, old);
        if rs.qualified {
            why_not.insert(old.clone(), "the lookup was qualified, so this may be another symbol".into());
        } else if defs.len() > 1 {
            why_not.insert(old.clone(), format!("{} definitions share the name", defs.len()));
        } else if defs.is_empty() {
            why_not.insert(old.clone(), "the map holds no definition of it".into());
        } else {
            follow.insert(old.clone(), (tied(ctx.caches, old), defs[0].2 == "type"));
        }
    }

    // every identifier carrying an old name, changed or left alone
    let names: BTreeSet<String> = renames.keys().cloned().collect();
    let sw = sweep(ctx.root, cs, &names);
    let mut edits: BTreeMap<String, Vec<(usize, usize, String)>> = BTreeMap::new();
    let mut left: Vec<(Hit, String)> = Vec::new();
    let (mut named, mut followed) = (0usize, 0usize);
    for h in sw.hits {
        let at = (h.path.clone(), h.line);
        let reason = if skip.contains(&at) {
            Some("skipped as asked".to_string())
        } else if site_lines.contains(&at) {
            None
        } else {
            match follow.get(&h.text) {
                Some((files, _)) if !files.contains(&h.path) => {
                    Some("the map ties nothing in this file to it".into())
                }
                Some((_, is_type)) if h.qualifier && !is_type => {
                    Some("names a module or type here, not the symbol".into())
                }
                Some(_) => None,
                None => why_not.get(&h.text).cloned(),
            }
        };
        match reason {
            None => {
                if site_lines.contains(&at) {
                    named += 1;
                } else {
                    followed += 1;
                }
                edits
                    .entry(h.path.clone())
                    .or_default()
                    .push((h.start, h.end, renames[&h.text].clone()));
            }
            Some(r) => left.push((h, r)),
        }
    }
    if edits.is_empty() {
        return Err(format!("nothing to rename - every `{}` site was skipped", rs.id));
    }
    let files = edits.len();
    for (path, mut list) in edits {
        let text = sw.texts.get(&path).cloned().unwrap_or_default();
        let new = splice(&path, &text, &mut list)?;
        put(ctx.root, cs, &path, Some(new))?;
    }
    let pairs: Vec<String> = renames.iter().map(|(o, n)| format!("`{o}` -> `{n}`")).collect();
    cs.ops.push(format!("rename {} ({})", pairs.join(", "), rs.id));
    cs.renames.extend(renames.clone());

    let mut out = format!(
        "# edit_rename {} -> changeset `{}` (staged, nothing written yet)\n{}\n{} identifier(s) in {files} file(s): {named} on the handle's own lines, {followed} followed through files the map ties to the symbol\n",
        rs.id,
        cs.id,
        pairs.join(", "),
        named + followed,
    );
    for new in renames.values() {
        for (p, l, k) in definitions(ctx.caches, new) {
            out.push_str(&format!("warning: `{new}` is already a {k} at {p}:{l} - the rename collides with it\n"));
        }
    }
    section(&mut out, "sites with no matching identifier", &unmatched);
    if !left.is_empty() {
        let sites: Vec<Site> = left
            .iter()
            .map(|(h, _)| Site {
                path: h.path.clone(),
                line: h.line,
                name: Some(h.text.clone()),
                kind: kind_at(ctx.caches, &h.path, h.line, &h.text).into(),
            })
            .collect();
        let handle = store.record(rs.derived("leftovers", sites));
        out.push_str(&format!(
            "\n## left alone - same name, not changed ({})\nhandle `{handle}` holds them: `edit_rename` result=\"{handle}\" to=\"{to}\" changeset=\"{}\" changes them too\n",
            left.len(),
            cs.id
        ));
        for (h, why) in left.iter().take(LIST_CAP) {
            out.push_str(&format!("{}:{} `{}` - {why}\n", h.path, h.line, h.quote));
        }
        if left.len() > LIST_CAP {
            out.push_str(&format!("… and {} more\n", left.len() - LIST_CAP));
        }
    }
    let spelled: Vec<String> = sw
        .mentions
        .iter()
        .map(|(p, l, n, q)| format!("{p}:{l} `{q}` - spells `{n}`"))
        .collect();
    section(&mut out, "comments and strings that spell an old name - not changed", &spelled);
    Ok(out)
}

// replaces the token, line or definition each site of a handle names with `text`
pub fn replace(
    ctx: &Ctx,
    store: &mut Store,
    result: &str,
    text: &str,
    target: &str,
    stage: &Stage,
) -> Result<Outcome, String> {
    let rs = store.result(result)?;
    usable(&rs)?;
    if !matches!(target, "token" | "line" | "definition") {
        return Err(format!("target `{target}` is not one of token | line | definition"));
    }
    let skip = parse_skip(&stage.skip)?;
    staged(ctx, store, stage, |ctx, _, cs| {
        let mut count = 0;
        let mut refused: Vec<String> = Vec::new();
        for (path, sites) in by_path(&rs.sites) {
            let sites: Vec<&Site> = sites
                .into_iter()
                .filter(|s| !skip.contains(&(s.path.clone(), s.line)))
                .collect();
            if sites.is_empty() {
                continue;
            }
            lines_stable(cs, &path)?;
            let Some(src) = text_of(ctx.root, cs, &path)? else {
                refused.push(format!("{path} - the file no longer exists"));
                continue;
            };
            let mut edits: Vec<(usize, usize, String)> = Vec::new();
            match target {
                "line" => {
                    for s in &sites {
                        let a = row_start(&src, s.line - 1);
                        let b = line_end(&src, a);
                        let nl = if src[a..b].ends_with('\n') { "\n" } else { "" };
                        edits.push((a, b, in_style(&src, format!("{}{nl}", reindent(text, &indent_at(&src, a))))));
                    }
                }
                _ => {
                    let (lang, tree) = parsed(&path, &src)?;
                    let toks = idents(&tree, &src, &|t| {
                        rs.matches(t) || sites.iter().any(|s| s.name.as_deref() == Some(t))
                    });
                    for s in &sites {
                        if target == "token" {
                            let found = site_toks(&toks, s, &rs);
                            if found.is_empty() {
                                refused.push(format!("{path}:{} `{}` - no matching identifier", s.line, quote(&src, s.line)));
                            }
                            edits.extend(found.into_iter().map(|t| (t.start, t.end, text.to_string())));
                            continue;
                        }
                        let Some(node) = definition(&tree, &src, lang, s) else {
                            refused.push(format!("{path}:{} `{}` - not a definition", s.line, quote(&src, s.line)));
                            continue;
                        };
                        let (start, end) = (node.start_byte(), node.end_byte());
                        let eol = src[end..].find('\n').map_or(src.len(), |i| end + i);
                        if starts_line(&src, start) && src[end..eol].trim().is_empty() {
                            let a = line_start(&src, start);
                            edits.push((a, eol, in_style(&src, reindent(text, &indent_at(&src, a)))));
                        } else {
                            edits.push((start, end, text.to_string()));
                        }
                    }
                }
            }
            if edits.is_empty() {
                continue;
            }
            count += edits.len();
            let new = splice(&path, &src, &mut edits)?;
            put(ctx.root, cs, &path, Some(new))?;
        }
        if count == 0 {
            let mut e = format!("nothing replaced through `{}`", rs.id);
            for r in &refused {
                e.push_str(&format!("\n{r}"));
            }
            return Err(e);
        }
        cs.ops.push(format!("replace {target} ({})", rs.id));
        let mut out = format!(
            "# edit_replace {} target={target} -> changeset `{}` (staged, nothing written yet)\n{count} replacement(s)\n",
            rs.id, cs.id
        );
        section(&mut out, "sites left alone", &refused);
        Ok(out)
    })
}

// removes what each site of a handle names, refusing while anything still names a removed definition
pub fn delete(ctx: &Ctx, store: &mut Store, result: &str, force: bool, stage: &Stage) -> Result<Outcome, String> {
    let rs = store.result(result)?;
    usable(&rs)?;
    let skip = parse_skip(&stage.skip)?;
    staged(ctx, store, stage, |ctx, store, cs| {
        // path -> the text the ranges were measured on, and the ranges
        let mut planned: BTreeMap<String, (String, Vec<Splice>)> = BTreeMap::new();
        let mut gone: BTreeSet<String> = BTreeSet::new();
        let mut refused: Vec<String> = Vec::new();
        let mut removed = 0;
        for (path, sites) in by_path(&rs.sites) {
            let sites: Vec<&Site> = sites
                .into_iter()
                .filter(|s| !skip.contains(&(s.path.clone(), s.line)))
                .collect();
            if sites.is_empty() {
                continue;
            }
            lines_stable(cs, &path)?;
            let Some(src) = text_of(ctx.root, cs, &path)? else {
                refused.push(format!("{path} - the file no longer exists"));
                continue;
            };
            let (lang, tree) = parsed(&path, &src)?;
            let mut ranges: Vec<(usize, usize, String)> = Vec::new();
            for s in &sites {
                let why = |e: String| format!("{path}:{} `{}` - {e}", s.line, quote(&src, s.line));
                let range = match s.kind.as_str() {
                    "func" | "const" | "type" => match definition(&tree, &src, lang, s) {
                        Some(node) => {
                            if let Some(n) = &s.name {
                                gone.insert(n.clone());
                            }
                            let lead = row_start(&src, lead_row(node, &src, lang));
                            Ok(removal(&src, lead.min(node.start_byte()), node.end_byte()))
                        }
                        None => Err("no definition starts there".to_string()),
                    },
                    "call" => call_statement(&tree, &src, lang, s).map(|n| removal(&src, n.start_byte(), n.end_byte())),
                    "import" | "reexport" => {
                        import_statement(&tree, &src, lang, s).map(|n| removal(&src, n.start_byte(), n.end_byte()))
                    }
                    "note" => kind_on_row(&tree, s.line - 1, lang.comment_kinds())
                        .map(|n| {
                            if starts_line(&src, n.start_byte()) {
                                removal(&src, n.start_byte(), n.end_byte())
                            } else {
                                // a trailing comment - take it and the spaces before it, keep the code
                                let before = src[..n.start_byte()].trim_end_matches([' ', '\t']).len();
                                (before, n.end_byte())
                            }
                        })
                        .ok_or_else(|| "no comment starts on that line".to_string()),
                    _ => Err("a usage inside an expression - `edit_replace` target=line instead".to_string()),
                };
                match range {
                    Ok((a, b)) => ranges.push((a, b, String::new())),
                    Err(e) => refused.push(why(e)),
                }
            }
            // a definition nested in another removed one goes with it
            ranges.sort_by(|a, b| (a.0, std::cmp::Reverse(a.1)).cmp(&(b.0, std::cmp::Reverse(b.1))));
            let mut kept: Vec<(usize, usize, String)> = Vec::new();
            for r in ranges {
                match kept.last_mut() {
                    Some(last) if r.0 < last.1 => last.1 = last.1.max(r.1),
                    _ => kept.push(r),
                }
            }
            removed += kept.len();
            if !kept.is_empty() {
                planned.insert(path, (src, kept));
            }
        }
        if planned.is_empty() {
            let mut e = format!("nothing deleted through `{}`", rs.id);
            for r in &refused {
                e.push_str(&format!("\n{r}"));
            }
            return Err(e);
        }

        // anything left naming a removed definition would no longer build
        if !gone.is_empty() {
            let sw = sweep(ctx.root, cs, &gone);
            let live: Vec<Hit> = sw
                .hits
                .into_iter()
                .filter(|h| !h.qualifier)
                .filter(|h| {
                    !planned
                        .get(&h.path)
                        .is_some_and(|(_, rs)| rs.iter().any(|r| r.0 <= h.start && h.end <= r.1))
                })
                .collect();
            if !live.is_empty() && !force {
                let sites: Vec<Site> = live
                    .iter()
                    .map(|h| Site {
                        path: h.path.clone(),
                        line: h.line,
                        name: Some(h.text.clone()),
                        kind: kind_at(ctx.caches, &h.path, h.line, &h.text).into(),
                    })
                    .collect();
                let handle = store.record(rs.derived("live", sites));
                let mut e = format!(
                    "refused - {} site(s) still name what this deletes, so the project would stop building.\n\
                     handle `{handle}` holds them: delete them in the same changeset first, rewrite them, or pass force=true\n",
                    live.len()
                );
                for h in live.iter().take(LIST_CAP) {
                    e.push_str(&format!("{}:{} `{}`\n", h.path, h.line, h.quote));
                }
                if live.len() > LIST_CAP {
                    e.push_str(&format!("… and {} more\n", live.len() - LIST_CAP));
                }
                return Err(e);
            }
        }

        let files = planned.len();
        for (path, (src, mut ranges)) in planned {
            let new = splice(&path, &src, &mut ranges)?;
            put(ctx.root, cs, &path, Some(new))?;
        }
        cs.ops.push(format!("delete ({})", rs.id));
        let mut out = format!(
            "# edit_delete {} -> changeset `{}` (staged, nothing written yet)\n{removed} removal(s) in {files} file(s){}\n",
            rs.id,
            cs.id,
            if force { " - forced past live references" } else { "" }
        );
        section(&mut out, "sites left alone", &refused);
        Ok(out)
    })
}

// adds `text` before or after the one site a handle names
pub fn insert(
    ctx: &Ctx,
    store: &mut Store,
    result: &str,
    text: &str,
    position: &str,
    stage: &Stage,
) -> Result<Outcome, String> {
    let rs = store.result(result)?;
    usable(&rs)?;
    if !matches!(position, "before" | "after") {
        return Err(format!("position `{position}` is not one of before | after"));
    }
    if text.trim().is_empty() {
        return Err("`text` is empty".into());
    }
    let skip = parse_skip(&stage.skip)?;
    let sites: Vec<Site> = rs
        .sites
        .iter()
        .filter(|s| !skip.contains(&(s.path.clone(), s.line)))
        .cloned()
        .collect();
    if sites.len() != 1 {
        let mut e = format!(
            "`{}` names {} sites - an insert needs exactly one; `skip` the others or narrow the lookup",
            rs.id,
            sites.len()
        );
        for s in sites.iter().take(LIST_CAP) {
            e.push_str(&format!("\n{}:{} {} {}", s.path, s.line, s.kind, s.name.as_deref().unwrap_or("")));
        }
        return Err(e);
    }
    let site = sites[0].clone();
    staged(ctx, store, stage, |ctx, _, cs| {
        let path = site.path.clone();
        lines_stable(cs, &path)?;
        let src = text_of(ctx.root, cs, &path)?.ok_or_else(|| format!("{path} no longer exists"))?;
        let def = if matches!(site.kind.as_str(), "func" | "const" | "type") {
            let (lang, tree) = parsed(&path, &src)?;
            definition(&tree, &src, lang, &site).map(|n| {
                let lead = row_start(&src, lead_row(n, &src, lang)).min(n.start_byte());
                (lead, line_end(&src, n.end_byte()), n.start_byte())
            })
        } else {
            None
        };
        let edit = match (def, position) {
            // beside a definition - a blank line between it and the new code
            (Some((_, end, first)), "after") => {
                let body = reindent(text, &indent_at(&src, first));
                let lead = if src[..end].ends_with('\n') { "\n" } else { "\n\n" };
                let next = &src[end..line_end(&src, end)];
                let trail = if end < src.len() && !next.trim().is_empty() { "\n\n" } else { "\n" };
                (end, end, format!("{lead}{body}{trail}"))
            }
            (Some((lead, _, first)), _) => {
                let body = reindent(text, &indent_at(&src, first));
                (lead, lead, format!("{body}\n\n"))
            }
            // beside any other line - on the line after or before it
            (None, _) => {
                let a = row_start(&src, site.line - 1);
                let body = reindent(text, &indent_at(&src, a));
                if position == "after" {
                    let b = line_end(&src, a);
                    let lead = if src[..b].ends_with('\n') { "" } else { "\n" };
                    (b, b, format!("{lead}{body}\n"))
                } else {
                    (a, a, format!("{body}\n"))
                }
            }
        };
        let mut edits = vec![(edit.0, edit.1, in_style(&src, edit.2))];
        let new = splice(&path, &src, &mut edits)?;
        put(ctx.root, cs, &path, Some(new))?;
        cs.ops.push(format!("insert {position} {}:{} ({})", path, site.line, rs.id));
        Ok(format!(
            "# edit_insert {} {position} {}:{} -> changeset `{}` (staged, nothing written yet)\n",
            rs.id, path, site.line, cs.id
        ))
    })
}
