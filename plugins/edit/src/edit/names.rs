use super::Site;
use crate::model::FileCache;
use std::collections::{BTreeMap, BTreeSet};

// names

// an identifier in every language the map reads
pub(super) fn valid_ident(s: &str) -> bool {
    let mut cs = s.chars();
    match cs.next() {
        Some(c) if c.is_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    cs.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

// `pattern` replaced inside `ident`, each match keeping its case shape - hello_all, Hello, HELLO
pub(super) fn substitute(ident: &str, pattern: &str, to: &str) -> String {
    if pattern.is_empty() {
        return ident.to_string();
    }
    let lower = ident.to_ascii_lowercase();
    let mut out = String::new();
    let mut i = 0;
    while let Some(off) = lower[i..].find(pattern) {
        let at = i + off;
        out.push_str(&ident[i..at]);
        out.push_str(&shaped(&ident[at..at + pattern.len()], to));
        i = at + pattern.len();
    }
    out.push_str(&ident[i..]);
    out
}

fn shaped(matched: &str, to: &str) -> String {
    let letters: Vec<char> = matched.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        return to.to_uppercase();
    }
    if letters.first().is_some_and(|c| c.is_uppercase()) {
        let mut cs = to.chars();
        return cs
            .next()
            .map(|c| c.to_uppercase().collect::<String>() + cs.as_str())
            .unwrap_or_default();
    }
    to.to_string()
}

fn path_of(c: &FileCache) -> String {
    c.rel_path.to_string_lossy().replace('\\', "/")
}

// where the map defines `name` - path, line, kind
pub(super) fn definitions(caches: &[FileCache], name: &str) -> Vec<(String, usize, &'static str)> {
    let mut out = Vec::new();
    for c in caches {
        let p = path_of(c);
        out.extend(c.funcs.iter().filter(|f| f.name == name).map(|f| (p.clone(), f.line, "func")));
        out.extend(c.consts.iter().filter(|k| k.name == name).map(|k| (p.clone(), k.line, "const")));
        out.extend(c.types.iter().filter(|t| t.name == name).map(|t| (p.clone(), t.line, "type")));
    }
    out
}

// files the map ties to `name` - a definition, call, usage or import of it
pub(super) fn tied(caches: &[FileCache], name: &str) -> BTreeSet<String> {
    caches
        .iter()
        .filter(|c| {
            c.funcs.iter().any(|f| f.name == name)
                || c.consts.iter().any(|k| k.name == name)
                || c.types.iter().any(|t| t.name == name)
                || c.calls.iter().chain(&c.uses).chain(&c.constructs).any(|s| s.name == name)
                || c.imports.iter().any(|i| {
                    i.names.iter().any(|n| n == name)
                        || i.module.rsplit([':', '.', '/']).next() == Some(name)
                })
        })
        .map(path_of)
        .collect()
}

// what the map calls the site of `name` on a line - so a follow-up handle edits it the right way
pub(super) fn kind_at(caches: &[FileCache], path: &str, line: usize, name: &str) -> &'static str {
    let Some(c) = caches.iter().find(|c| path_of(c) == path) else {
        return "site";
    };
    if c.funcs.iter().any(|f| f.line == line && f.name == name) {
        "func"
    } else if c.consts.iter().any(|k| k.line == line && k.name == name) {
        "const"
    } else if c.types.iter().any(|t| t.line == line && t.name == name) {
        "type"
    } else if c.calls.iter().any(|s| s.line == line && s.name == name) {
        "call"
    } else if c.constructs.iter().any(|s| s.line == line && s.name == name) {
        "construct"
    } else if c.imports.iter().any(|i| i.line == line) {
        "import"
    } else {
        "use"
    }
}

pub(super) fn parse_skip(skip: &[String]) -> Result<BTreeSet<(String, usize)>, String> {
    skip.iter()
        .map(|s| {
            let (p, l) = s
                .trim()
                .rsplit_once(':')
                .ok_or_else(|| format!("skip entry `{s}` is not `path:line`"))?;
            let line = l
                .parse::<usize>()
                .map_err(|_| format!("skip entry `{s}` is not `path:line`"))?;
            Ok((p.trim_start_matches("./").to_string(), line))
        })
        .collect()
}

pub(super) fn by_path(sites: &[Site]) -> BTreeMap<String, Vec<&Site>> {
    let mut out: BTreeMap<String, Vec<&Site>> = BTreeMap::new();
    for s in sites {
        out.entry(s.path.clone()).or_default().push(s);
    }
    out
}
