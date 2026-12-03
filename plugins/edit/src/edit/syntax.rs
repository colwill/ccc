use super::lines::starts_line;
use super::{ResultSet, Site, CALL_WRAPPERS};
use crate::languages::Language;
use std::collections::BTreeSet;
use std::path::Path;
use tree_sitter::{Node, Parser, Tree};

// syntax

fn parse(lang: Language, src: &str) -> Option<Tree> {
    let mut p = Parser::new();
    p.set_language(&lang.ts_language()).ok()?;
    p.parse(src, None)
}

pub(super) fn parsed(rel: &str, text: &str) -> Result<(Language, Tree), String> {
    let lang = Language::from_path(Path::new(rel))
        .ok_or_else(|| format!("{rel} is not a language the map parses - use `edit_text` for it"))?;
    let tree = parse(lang, text).ok_or_else(|| format!("{rel} could not be parsed"))?;
    Ok((lang, tree))
}

// one identifier token in a parsed file
#[derive(Debug, Clone)]
pub(super) struct Tok {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) line: usize,
    pub(super) text: String,
    // on the path side of `a::b` - a module or type, never a function or value
    pub(super) qualifier: bool,
}

fn is_ident(kind: &str) -> bool {
    kind == "identifier" || kind.ends_with("_identifier")
}

// every identifier leaf the tree holds whose text `want` accepts
pub(super) fn idents(tree: &Tree, src: &str, want: &dyn Fn(&str) -> bool) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.child_count() == 0 && n.is_named() && is_ident(n.kind()) {
            let text = &src[n.byte_range()];
            if want(text) {
                out.push(Tok {
                    start: n.start_byte(),
                    end: n.end_byte(),
                    line: n.start_position().row + 1,
                    text: text.to_string(),
                    qualifier: in_qualifier(n),
                });
            }
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    out.sort_by_key(|t| t.start);
    out
}

// a token on the path side of `a::b` - climbs through `a::b::c` so `b` counts too
fn in_qualifier(n: Node) -> bool {
    let mut cur = n;
    while let Some(p) = cur.parent() {
        let field = match p.kind() {
            "scoped_identifier" | "scoped_type_identifier" | "scoped_use_list" => "path",
            "qualified_identifier" => "scope",
            "qualified_name" => "qualifier",
            _ => return false,
        };
        if p.child_by_field_name(field).is_some_and(|c| c.id() == cur.id()) {
            return true;
        }
        cur = p;
    }
    false
}

fn is_texty(lang: Language, kind: &str) -> bool {
    lang.comment_kinds().contains(&kind) || kind.contains("string") || kind == "char_literal"
}

// comments and strings that spell one of `names` as a word - prose and literals an edit leaves alone
pub(super) fn mentions(tree: &Tree, src: &str, lang: Language, names: &BTreeSet<String>) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if is_texty(lang, n.kind()) {
            let text = &src[n.byte_range()];
            for name in names {
                if let Some(off) = word_at(text, name) {
                    let line = src[..n.start_byte() + off].matches('\n').count() + 1;
                    out.push((line, name.clone()));
                }
            }
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    out.sort();
    out.dedup();
    out
}

// where `word` first sits in `text` with no identifier character either side
fn word_at(text: &str, word: &str) -> Option<usize> {
    let is_id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut from = 0;
    while let Some(off) = text[from..].find(word) {
        let at = from + off;
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        if !before.is_some_and(is_id) && !after.is_some_and(is_id) {
            return Some(at);
        }
        from = at + word.len().max(1);
    }
    None
}

// the identifiers a site stands for on its own line - its indexed name, else whatever the lookup matched
pub(super) fn site_toks<'t>(toks: &'t [Tok], site: &Site, rs: &ResultSet) -> Vec<&'t Tok> {
    let on: Vec<&Tok> = toks.iter().filter(|t| t.line == site.line).collect();
    let named: Vec<&Tok> = on
        .iter()
        .copied()
        .filter(|t| site.name.as_deref() == Some(t.text.as_str()))
        .collect();
    if !named.is_empty() {
        return named;
    }
    on.into_iter().filter(|t| rs.matches(&t.text)).collect()
}

// node kinds that define something a site can name
fn def_kinds(lang: Language) -> Vec<&'static str> {
    let mut k: Vec<&'static str> = lang.func_kinds().to_vec();
    k.extend(lang.const_kinds());
    k.extend(lang.type_kinds().iter().map(|(kind, _)| *kind));
    k.extend(lang.variant_kinds());
    k
}

// the definition a site names, widened to what carries it - an export, decorators, a lone spec or statement
pub(super) fn definition<'t>(tree: &'t Tree, src: &str, lang: Language, site: &Site) -> Option<Node<'t>> {
    let name = site.name.as_deref()?;
    let kinds = def_kinds(lang);
    for t in idents(tree, src, &|t| t == name).iter().filter(|t| t.line == site.line) {
        let leaf = tree.root_node().descendant_for_byte_range(t.start, t.end)?;
        let mut cur = leaf.parent();
        let mut found = None;
        while let Some(p) = cur {
            if kinds.contains(&p.kind()) {
                found = Some(p);
                break;
            }
            cur = p.parent();
        }
        let Some(mut d) = found else {
            continue;
        };
        while let Some(p) = d.parent() {
            let k = p.kind();
            let lone = p.named_child_count() == 1;
            let wraps = match k {
                "lexical_declaration" | "variable_declaration" => lone,
                "expression_statement" | "type_declaration" | "const_declaration" | "var_declaration" => lone,
                _ => lang.doc_wrapper_kinds().contains(&k),
            };
            if !wraps {
                break;
            }
            d = p;
        }
        return Some(d);
    }
    None
}

// the last row a node occupies - a node that ends at column 0 ended on the row before
fn end_row(n: Node) -> usize {
    let e = n.end_position();
    if e.column == 0 && e.row > n.start_position().row {
        e.row - 1
    } else {
        e.row
    }
}

// first row of a definition counting the doc comments and attributes stacked directly on it
pub(super) fn lead_row(node: Node, src: &str, lang: Language) -> usize {
    let mut row = node.start_position().row;
    let mut s = node.prev_sibling();
    while let Some(p) = s {
        let k = p.kind();
        let attaches = lang.comment_kinds().contains(&k) || lang.annotation_kinds().contains(&k);
        if !attaches || end_row(p) + 1 != row || !starts_line(src, p.start_byte()) {
            break;
        }
        row = p.start_position().row;
        s = p.prev_sibling();
    }
    row
}

// the first node of one of `kinds` that starts on `row` (0-based)
pub(super) fn kind_on_row<'t>(tree: &'t Tree, row: usize, kinds: &[&str]) -> Option<Node<'t>> {
    let mut stack = vec![tree.root_node()];
    let mut best: Option<Node<'t>> = None;
    while let Some(n) = stack.pop() {
        if n.start_position().row > row || n.end_position().row < row {
            continue;
        }
        if n.start_position().row == row && kinds.contains(&n.kind()) {
            if best.map_or(true, |b| n.start_byte() < b.start_byte()) {
                best = Some(n);
            }
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    best
}

// the statement a call is the whole of - `charge(1);`, `await send(x)`, `close()?;`
pub(super) fn call_statement<'t>(tree: &'t Tree, src: &str, lang: Language, site: &Site) -> Result<Node<'t>, String> {
    let name = site.name.as_deref().ok_or("the site names no call")?;
    let calls = lang.call_kinds();
    for t in idents(tree, src, &|t| t == name).iter().filter(|t| t.line == site.line) {
        let Some(leaf) = tree.root_node().descendant_for_byte_range(t.start, t.end) else {
            continue;
        };
        let mut cur = leaf.parent();
        let mut call = None;
        while let Some(p) = cur {
            if calls.contains(&p.kind()) {
                call = Some(p);
                break;
            }
            cur = p.parent();
        }
        let Some(mut c) = call else {
            continue;
        };
        loop {
            let Some(p) = c.parent() else {
                break;
            };
            if p.kind() == "expression_statement" {
                return Ok(p);
            }
            if !CALL_WRAPPERS.contains(&p.kind()) {
                return Err("its value is used by the code around it - `edit_replace` target=line instead".into());
            }
            c = p;
        }
    }
    Err("no call to it on that line".into())
}

// the import statement a site sits in, if removing it takes no other name with it
pub(super) fn import_statement<'t>(tree: &'t Tree, src: &str, lang: Language, site: &Site) -> Result<Node<'t>, String> {
    let row = site.line - 1;
    if lang == Language::Go {
        if let Some(spec) = kind_on_row(tree, row, &["import_spec"]) {
            return Ok(spec);
        }
    }
    let node = kind_on_row(tree, row, lang.import_kinds()).ok_or("no import statement starts on that line")?;
    let text = &src[node.byte_range()];
    if text.contains('{') || text.contains(',') {
        return Err("the import binds other names too - `edit_text` the one name out of it".into());
    }
    Ok(node)
}
