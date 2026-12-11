use super::detect::FIXTURE_DIRS;
use super::services::assign;
use super::UncoveredProject;
use crate::coverage::{CrateDeps, Reach};
// read in ccc-coverage, whose test commands name a crate by it too; still published from here
pub use crate::manifest::manifest_identity;
use crate::model::FileCache;
use crate::paths::path_str;
use globset::GlobSet;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

// a manifest the walk found, with the project it declares
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    pub identity: String,
    // the directory it governs, relative to the root
    pub dir: String,
    // the manifest itself, relative to the root
    pub file: String,
    // a Cargo.toml's dependencies - see `cargo_deps`
    pub deps: Option<CrateDeps>,
}

// Every project identity a manifest declares, with the directory it governs.
// Shared by `coverage` (names alone) and `project_identities` (mapped to services).
pub fn manifest_identities(root: &Path) -> Vec<(String, String)> {
    manifest_files(root).into_iter().map(|m| (m.identity, m.dir)).collect()
}

// Each rust crate's dependencies, keyed by the name its code calls it - what `coverage::Reach::with_deps` rules
// calls out by
pub fn crate_deps(manifests: &[ManifestFile]) -> BTreeMap<String, CrateDeps> {
    manifests.iter().filter_map(|m| Some((m.identity.replace('-', "_"), m.deps.clone()?))).collect()
}

// What a qualifier can name and what each file may reach, read through the project's manifests: each one's
// identity and the directory it governs, and what cargo builds each rust crate against. The one way the
// reports, the server and the visualiser read it, so a call reaches the same place in each.
pub fn reach_through(caches: &[FileCache], manifests: &[ManifestFile]) -> Reach {
    let projects: Vec<(String, String)> = manifests.iter().map(|m| (m.identity.clone(), m.dir.clone())).collect();
    Reach::of(caches, &projects).with_deps(&crate_deps(manifests))
}

// The projects below the root a service map leaves out - most often a service added after the map,
// whose changes put nothing under test until it is named. The root's manifest and test data are skipped.
pub(super) fn uncovered(manifests: &[ManifestFile], matchers: &[(String, GlobSet)]) -> Vec<UncoveredProject> {
    manifests
        .iter()
        .filter(|m| !m.dir.is_empty())
        .filter(|m| !m.dir.split('/').any(|c| FIXTURE_DIRS.contains(&c)))
        .filter(|m| assign(matchers, &m.file).is_empty())
        .map(|m| UncoveredProject { manifest: m.file.clone(), identity: m.identity.clone() })
        .collect()
}

// the manifests `manifest_identities` reads, each with its own path
pub fn manifest_files(root: &Path) -> Vec<ManifestFile> {
    const MANIFESTS: &[&str] = &["Cargo.toml", "go.mod", "package.json"];
    const SKIP: &[&str] = &[
        ".git", "target", "node_modules", "dist", "build", "out", "vendor", ".ccc",
    ];
    // a project `.ccc/map.json` excludes declares nothing ccc reads; a map.json it cannot read the scan reports
    let exclude = crate::exclude::Exclude::load(root).unwrap_or_default();
    let mut out: Vec<ManifestFile> = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    // bounded walk: manifests live near the top of a tree, not deep inside it
    let mut budget = 2_000usize;
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if budget == 0 {
                return out;
            }
            budget -= 1;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let excluded = || path.strip_prefix(root).is_ok_and(|rel| exclude.excludes(&path_str(rel)));
            if path.is_dir() {
                if !name.starts_with('.') && !SKIP.contains(&name.as_str()) && !excluded() {
                    dirs.push(path);
                }
                continue;
            }
            if !MANIFESTS.contains(&name.as_str()) || excluded() {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let Some(id) = manifest_identity(&name, &text) else { continue };
            let rel_dir = path
                .parent()
                .and_then(|p| p.strip_prefix(root).ok())
                .map(path_str)
                .unwrap_or_default();
            let file = path.strip_prefix(root).map(path_str).unwrap_or_else(|_| name.clone());
            let deps = (name == "Cargo.toml").then(|| cargo_deps(&text));
            out.push(ManifestFile { identity: id, dir: rel_dir, file, deps });
        }
    }
    out
}


// which of a crate's dependency tables an entry is in
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DepKind {
    Normal,
    Dev,
    Build,
}

// The dependency table a Cargo.toml header opens, with the one dependency a `[dependencies.name]` table is
// about. A platform's own tables (`[target.'cfg(unix)'.dependencies]`) count as the plain ones; the
// versions `[workspace.dependencies]` sets for members are no dependency of anything.
fn dep_table(header: &str) -> Option<(DepKind, Option<&str>)> {
    let rest = match header.strip_prefix("target.") {
        // the platform: a quoted cfg or triple, or a bare triple
        Some(r) => match r.chars().next()? {
            q @ ('\'' | '"') => {
                let close = r[1..].find(q)? + 1;
                r[close + 1..].strip_prefix('.')?
            }
            _ => r.split_once('.')?.1,
        },
        None => header,
    };
    let (kind, rest) = if let Some(x) = rest.strip_prefix("dev-dependencies") {
        (DepKind::Dev, x)
    } else if let Some(x) = rest.strip_prefix("build-dependencies") {
        (DepKind::Build, x)
    } else if let Some(x) = rest.strip_prefix("dependencies") {
        (DepKind::Normal, x)
    } else {
        return None;
    };
    match rest {
        "" => Some((kind, None)),
        x => x.strip_prefix('.').map(|name| (kind, Some(name.trim().trim_matches('"')))),
    }
}

// the crate an inline table's `package = "..."` renames a dependency to
fn renamed(value: &str) -> Option<&str> {
    value.match_indices("package").find_map(|(at, _)| {
        // a key of its own, not a word inside a path or another key
        let before = value[..at].trim_end().chars().last()?;
        if !matches!(before, '{' | ',') {
            return None;
        }
        let rest = value[at + "package".len()..].trim_start().strip_prefix('=')?.trim_start().strip_prefix('"')?;
        Some(&rest[..rest.find('"')?])
    })
}

// A Cargo.toml's dependencies, each by the name the crate's code calls it: the key, or the crate a renamed one
// stands for (`package = "..."`), `-` read as `_`. Parsed narrowly, like `manifest_identity`: the three
// dependency tables - plain, dotted (`x.workspace = true`) and one table per dependency
// (`[dependencies.x]`) - and nothing else.
pub fn cargo_deps(text: &str) -> CrateDeps {
    // (table, key) -> the crate it names
    let mut named: BTreeMap<(DepKind, String), String> = BTreeMap::new();
    let mut table: Option<(DepKind, Option<String>)> = None;
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if t.starts_with('[') {
            let header = t.trim_start_matches('[').trim_end_matches(']').trim();
            table = dep_table(header).map(|(kind, one)| (kind, one.map(str::to_string)));
            if let Some((kind, Some(key))) = &table {
                named.insert((*kind, key.clone()), key.clone());
            }
            continue;
        }
        let Some((kind, one)) = &table else { continue };
        let Some((key, value)) = t.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        let unquote = |v: &str| v.trim().trim_matches('"').to_string();
        match one {
            // `[dependencies.x]`: only its `package` says anything about which crate
            Some(dep) => {
                if key == "package" {
                    named.insert((*kind, dep.clone()), unquote(value));
                }
            }
            None => {
                let (dep, sub) = match key.split_once('.') {
                    Some((dep, sub)) => (dep.trim().trim_matches('"'), Some(sub.trim())),
                    None => (key.trim_matches('"'), None),
                };
                if dep.is_empty() {
                    continue;
                }
                let entry = named.entry((*kind, dep.to_string())).or_insert_with(|| dep.to_string());
                match sub {
                    Some("package") => *entry = unquote(value),
                    None => {
                        if let Some(real) = renamed(value) {
                            *entry = real.to_string();
                        }
                    }
                    Some(_) => {}
                }
            }
        }
    }
    let mut deps = CrateDeps::default();
    for ((kind, _), krate) in named {
        let krate = krate.replace('-', "_");
        match kind {
            DepKind::Normal => deps.normal.insert(krate),
            DepKind::Dev => deps.dev.insert(krate),
            DepKind::Build => deps.build.insert(krate),
        };
    }
    deps
}
