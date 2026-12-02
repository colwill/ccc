// What a diff did beyond the bodies of the functions still standing: the functions it took out, the types and
// constants whose own lines it changed, and the code at module level it changed or took out. The base side of
// each file is read from git, so lines taken out are put down to whatever held them then - never to the
// definition that happens to sit beside the gap they left.
use super::services::assign;
use super::{ChangedDefinition, DeletedFunction, ModuleCode};
use crate::conventions::is_test_code;
use crate::diff::Removal;
use crate::extract::extract;
use crate::git::git_bytes;
use crate::languages::Language;
use crate::model::{Const, FileCache, Func, TypeDef};
use crate::paths::path_str;
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// a function as the base held it
pub struct BaseFunc {
    name: String,
    owner: Option<String>,
    // decorators and attributes included
    lines: (usize, usize),
    test: bool,
}

// a type, or a constant no type or function holds, as the base held it
pub struct BaseDef {
    name: String,
    kind: String,
    lines: (usize, usize),
}

// The base side of one source file the diff took lines out of, read as the map would have read it then
pub struct BaseFile {
    old: String,
    // `None` when the file is gone
    new: Option<String>,
    // base-side ranges, each with whether the head put nothing in their place
    ranges: Vec<(usize, usize, bool)>,
    funcs: Vec<BaseFunc>,
    defs: Vec<BaseDef>,
    // lines taken out at module level: in no definition, with nothing put in their place, and not blank
    module: Vec<(usize, usize)>,
}

// Read the base side of every source file the diff took lines out of, side by side. A file git cannot show,
// that is not UTF-8 or does not parse is left out: what it lost cannot be told apart from what it kept.
pub fn read_base(root: &Path, base_sha: &str, removals: &[Removal]) -> Vec<BaseFile> {
    crate::par::map(removals.len(), |i| read_one(root, base_sha, &removals[i]))
        .into_iter()
        .flatten()
        .collect()
}

fn read_one(root: &Path, base_sha: &str, r: &Removal) -> Option<BaseFile> {
    let lang = Language::from_path(Path::new(&r.old))?;
    let bytes = git_bytes(root, &["show", &format!("{base_sha}:./{}", r.old)]).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let ex = extract(lang, &text)?;
    let funcs: Vec<BaseFunc> = ex
        .funcs
        .iter()
        .map(|f| BaseFunc {
            name: f.name.clone(),
            owner: f.owner.clone(),
            lines: func_span(f),
            test: is_test_code(&r.old, f.test_ctx, &f.name),
        })
        .collect();
    let func_spans: Vec<(usize, usize)> = funcs.iter().map(|f| f.lines).collect();
    let defs: Vec<BaseDef> = definitions(&ex.types, &ex.consts, &func_spans)
        .into_iter()
        .map(|(name, kind, lines)| BaseDef { name, kind, lines })
        .collect();
    let spans: Vec<(usize, usize)> = func_spans.iter().copied().chain(defs.iter().map(|d| d.lines)).collect();
    let pure: Vec<(usize, usize)> = r.ranges.iter().filter(|r| r.2).map(|&(s, e, _)| (s, e)).collect();
    let lines: Vec<&str> = text.lines().collect();
    let module = trim_blank(&outside(&pure, &spans), &lines);
    Some(BaseFile { old: r.old.clone(), new: r.new.clone(), ranges: r.ranges.clone(), funcs, defs, module })
}

// a function's lines, its decorators and attributes included
fn func_span(f: &Func) -> (usize, usize) {
    (f.head(), f.end_line.max(f.start_line))
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 <= b.1 && b.0 <= a.1
}

fn within(inner: (usize, usize), outer: (usize, usize)) -> bool {
    outer.0 <= inner.0 && inner.1 <= outer.1
}

// The types, and the constants no type or function holds, each with its kind and lines. A constant inside a
// type is one of its members (an enum's variants, a class's constants) and one inside a function is part of
// its body: a change to either is a change to what holds it.
fn definitions(
    types: &[TypeDef],
    consts: &[Const],
    funcs: &[(usize, usize)],
) -> Vec<(String, String, (usize, usize))> {
    let type_spans: Vec<(usize, usize)> = types.iter().map(TypeDef::span).collect();
    let held = |span: (usize, usize)| funcs.iter().chain(&type_spans).any(|&o| within(span, o));
    types
        .iter()
        .filter(|t| !funcs.iter().any(|&o| within(t.span(), o)))
        .map(|t| (t.name.clone(), t.kind.clone(), t.span()))
        .chain(consts.iter().filter(|c| !held(c.span())).map(|c| (c.name.clone(), "const".to_string(), c.span())))
        .collect()
}

// the parts of `ranges` no span holds
fn outside(ranges: &[(usize, usize)], spans: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut pieces: Vec<(usize, usize)> = ranges.iter().copied().filter(|&(s, e)| s <= e).collect();
    for &(a, b) in spans {
        pieces = pieces
            .into_iter()
            .flat_map(|(s, e)| {
                if !overlaps((s, e), (a, b)) {
                    return vec![(s, e)];
                }
                let mut left = Vec::new();
                if s < a {
                    left.push((s, a - 1));
                }
                if b < e {
                    left.push((b + 1, e));
                }
                left
            })
            .collect();
    }
    pieces
}

// each piece without its leading and trailing blank lines, and none that is only blank
fn trim_blank(pieces: &[(usize, usize)], lines: &[&str]) -> Vec<(usize, usize)> {
    let blank = |n: usize| lines.get(n.wrapping_sub(1)).is_none_or(|l| l.trim().is_empty());
    pieces
        .iter()
        .filter_map(|&(s, e)| {
            let e = e.min(lines.len());
            let s = (s..=e).find(|&n| !blank(n))?;
            let e = (s..=e).rev().find(|&n| !blank(n))?;
            Some((s, e))
        })
        .collect()
}

// what the diff did beyond the bodies of the functions still standing
#[derive(Default)]
pub struct Beyond {
    // functions still standing that lines were taken out of - their decorators included - which the head side
    // alone cannot see: the lines are gone, and the gap they left touches nothing
    pub touched: BTreeSet<(usize, usize)>,
    pub deleted_functions: Vec<DeletedFunction>,
    pub changed_definitions: Vec<ChangedDefinition>,
    pub module_code: Vec<ModuleCode>,
}

// Read the diff's ranges on both sides against what each side defines. `hunks` is the head side, the map
// `caches` its definitions; `base` the base side of every file that lost lines.
pub fn beyond(
    root: &Path,
    caches: &[FileCache],
    hunks: &BTreeMap<String, Vec<(usize, usize)>>,
    base: &[BaseFile],
    matchers: &[(String, GlobSet)],
) -> Beyond {
    let mut out = Beyond::default();
    let by_path: BTreeMap<String, usize> =
        caches.iter().enumerate().map(|(i, c)| (path_str(&c.rel_path), i)).collect();
    // head-side definitions changed by a base-side removal, by file
    let mut defs_touched: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();

    for b in base {
        let services = assign(matchers, b.new.as_deref().unwrap_or(&b.old));
        let head = match &b.new {
            Some(p) => match by_path.get(p) {
                Some(&i) => Some(i),
                // the head no longer parses it, or no longer maps it: nothing to tell what went from what stayed
                None => continue,
            },
            None => None,
        };
        let removed = |span: (usize, usize)| b.ranges.iter().any(|&(s, e, _)| overlaps(span, (s, e)));

        // functions: the k-th one of a name and type in the base is the k-th one in the head, and any past the
        // head's count were taken out
        let head_funcs: Vec<&Func> = head.map_or(Vec::new(), |i| caches[i].funcs.iter().collect());
        let mut seen: BTreeMap<(&str, Option<&str>), usize> = BTreeMap::new();
        for f in &b.funcs {
            let key = (f.name.as_str(), f.owner.as_deref());
            let k = *seen.entry(key).and_modify(|n| *n += 1).or_insert(0);
            if !removed(f.lines) {
                continue;
            }
            let still = head_funcs
                .iter()
                .enumerate()
                .filter(|(_, h)| (h.name.as_str(), h.owner.as_deref()) == key)
                .nth(k)
                .map(|(ki, _)| ki);
            match (head, still) {
                (Some(fi), Some(ki)) => {
                    out.touched.insert((fi, ki));
                }
                _ => out.deleted_functions.push(DeletedFunction {
                    services: services.clone(),
                    file: b.old.clone(),
                    function: f.name.clone(),
                    owner: f.owner.clone(),
                    lines: [f.lines.0, f.lines.1],
                    test: f.test,
                }),
            }
        }

        // types and constants, the same way
        let head_defs = head.map_or(Vec::new(), |i| head_definitions(&caches[i]));
        let mut seen: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        // a removal inside a method changes the method, not the class around it
        let base_funcs: Vec<(usize, usize)> = b.funcs.iter().map(|f| f.lines).collect();
        let own: Vec<(usize, usize)> = outside(
            &b.ranges.iter().map(|&(s, e, _)| (s, e)).collect::<Vec<_>>(),
            &base_funcs,
        );
        for d in &b.defs {
            let key = (d.name.as_str(), d.kind.as_str());
            let k = *seen.entry(key).and_modify(|n| *n += 1).or_insert(0);
            if !own.iter().any(|&r| overlaps(r, d.lines)) {
                continue;
            }
            let still = head_defs
                .iter()
                .enumerate()
                .filter(|(_, (n, kind, _))| (n.as_str(), kind.as_str()) == key)
                .nth(k)
                .map(|(di, _)| di);
            match (head, still) {
                (Some(fi), Some(di)) => {
                    defs_touched.entry(fi).or_default().insert(di);
                }
                _ => out.changed_definitions.push(ChangedDefinition {
                    services: services.clone(),
                    file: b.old.clone(),
                    name: d.name.clone(),
                    kind: d.kind.clone(),
                    lines: [d.lines.0, d.lines.1],
                    removed: true,
                }),
            }
        }

        out.module_code.extend(b.module.iter().map(|&(s, e)| ModuleCode {
            services: services.clone(),
            file: b.old.clone(),
            lines: [s, e],
            removed: true,
        }));
    }

    // the head side: lines a diff put in, read against the map
    for (fi, cache) in caches.iter().enumerate() {
        let rel = path_str(&cache.rel_path);
        let ranges = hunks.get(&rel);
        let touched = defs_touched.get(&fi);
        if ranges.is_none() && touched.is_none() {
            continue;
        }
        let ranges: Vec<(usize, usize)> = ranges
            .map_or(Vec::new(), |r| r.iter().map(|&(s, e)| (s, e.min(cache.lines.max(s)))).collect());
        let services = assign(matchers, &rel);
        let funcs: Vec<(usize, usize)> = cache.funcs.iter().map(func_span).collect();
        // what changed outside every function: lines put in, and gaps no function holds both sides of
        let own = outside(&ranges, &funcs);
        let gaps: Vec<usize> = ranges
            .iter()
            .filter(|&&(s, e)| s > e)
            .map(|&(_, e)| e)
            .filter(|&c| !funcs.iter().any(|&f| within((c, c + 1), f)))
            .collect();
        let defs = head_definitions(cache);
        for (di, (name, kind, span)) in defs.iter().enumerate() {
            let changed = own.iter().any(|&r| overlaps(r, *span))
                || gaps.iter().any(|&c| within((c, c + 1), *span))
                || touched.is_some_and(|t| t.contains(&di));
            if changed {
                out.changed_definitions.push(ChangedDefinition {
                    services: services.clone(),
                    file: rel.clone(),
                    name: name.clone(),
                    kind: kind.clone(),
                    lines: [span.0, span.1],
                    removed: false,
                });
            }
        }
        let spans: Vec<(usize, usize)> = funcs.iter().copied().chain(defs.iter().map(|d| d.2)).collect();
        let module = outside(&own, &spans);
        if module.is_empty() {
            continue;
        }
        // blank lines are no code: read them off the file as it stands
        let Ok(text) = std::fs::read_to_string(root.join(&cache.rel_path)) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        out.module_code.extend(trim_blank(&module, &lines).into_iter().map(|(s, e)| ModuleCode {
            services: services.clone(),
            file: rel.clone(),
            lines: [s, e],
            removed: false,
        }));
    }

    out.deleted_functions.sort_by(|a, b| (&a.file, a.lines[0]).cmp(&(&b.file, b.lines[0])));
    out.changed_definitions.sort_by(|a, b| (&a.file, a.removed, a.lines[0]).cmp(&(&b.file, b.removed, b.lines[0])));
    out.module_code.sort_by(|a, b| (&a.file, a.removed, a.lines[0]).cmp(&(&b.file, b.removed, b.lines[0])));
    out
}

fn head_definitions(cache: &FileCache) -> Vec<(String, String, (usize, usize))> {
    let funcs: Vec<(usize, usize)> = cache.funcs.iter().map(func_span).collect();
    definitions(&cache.types, &cache.consts, &funcs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_cuts_spans_out_of_ranges() {
        assert_eq!(outside(&[(1, 10)], &[(3, 4), (8, 12)]), vec![(1, 2), (5, 7)]);
        // a gap is no line, so nothing is outside it
        assert!(outside(&[(5, 4)], &[]).is_empty());
        assert!(outside(&[(2, 3)], &[(1, 5)]).is_empty());
    }

    #[test]
    fn blank_lines_trim_off_and_a_blank_piece_goes() {
        let lines = ["use a;", "", "", "fn f() {}", "", "const X: u8 = 1;", ""];
        assert_eq!(trim_blank(&[(1, 3), (2, 3), (5, 9)], &lines), vec![(1, 1), (6, 6)]);
    }
}
