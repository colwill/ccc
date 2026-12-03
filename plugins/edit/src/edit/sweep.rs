use super::lines::quote;
use super::syntax::{idents, mentions, parsed};
use super::Changeset;
use crate::languages::Language;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// the project sweep

// one identifier carrying a swept name
#[derive(Debug, Clone)]
pub(super) struct Hit {
    pub(super) path: String,
    pub(super) line: usize,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: String,
    pub(super) qualifier: bool,
    pub(super) quote: String,
}

#[derive(Default)]
pub(super) struct Sweep {
    pub(super) hits: Vec<Hit>,
    pub(super) mentions: Vec<(String, usize, String, String)>,
    pub(super) texts: BTreeMap<String, String>,
}

// every source file under the root as this changeset leaves it
fn project_files(root: &Path, cs: &Changeset) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = crate::scan::collect_files(root)
        .unwrap_or_default()
        .iter()
        .filter_map(|p| p.strip_prefix(root).ok())
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    for (rel, fc) in &cs.files {
        match fc.after {
            Some(_) if Language::from_path(Path::new(rel)).is_some() => {
                out.insert(rel.clone());
            }
            None => {
                out.remove(rel);
            }
            _ => {}
        }
    }
    out
}

// every identifier in the project spelled as one of `names`, plus the comments and strings that spell them
pub(super) fn sweep(root: &Path, cs: &Changeset, names: &BTreeSet<String>) -> Sweep {
    let mut out = Sweep::default();
    for rel in project_files(root, cs) {
        let text = match cs.files.get(&rel) {
            Some(fc) => fc.after.clone(),
            None => fs::read_to_string(root.join(&rel)).ok(),
        };
        let Some(text) = text else {
            continue;
        };
        if !names.iter().any(|n| text.contains(n.as_str())) {
            continue;
        }
        let Ok((lang, tree)) = parsed(&rel, &text) else {
            continue;
        };
        for t in idents(&tree, &text, &|t| names.contains(t)) {
            out.hits.push(Hit {
                path: rel.clone(),
                line: t.line,
                start: t.start,
                end: t.end,
                quote: quote(&text, t.line),
                text: t.text,
                qualifier: t.qualifier,
            });
        }
        for (line, name) in mentions(&tree, &text, lang, names) {
            out.mentions.push((rel.clone(), line, name, quote(&text, line)));
        }
        out.texts.insert(rel, text);
    }
    out
}
