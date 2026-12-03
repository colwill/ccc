use super::lockfiles::xml_attr;
use super::source::{base_name, Cached, DiskSource, Source};
use super::{AuditReport, Ecosystem, Package};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// where an editor should draw a finding. A direct dependency points at its own
// declaration; a transitive one points at each direct dependency that pulls it
// in, because that is the line a person can actually change.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub manifest: String,
    pub line: usize,
    // the direct dependency whose line this is - the package itself when direct
    pub via: String,
}

// manifests that declare dependencies by name, per ecosystem
const DECLARING: &[(&str, Ecosystem)] = &[
    ("Cargo.toml", Ecosystem::CratesIo),
    ("package.json", Ecosystem::Npm),
    ("pyproject.toml", Ecosystem::PyPi),
    ("Pipfile", Ecosystem::PyPi),
    ("requirements.txt", Ecosystem::PyPi),
    ("go.mod", Ecosystem::Go),
];

// the manifest lines to draw on, resolved once and reused. A caller with many
// packages to place - a dependency delta, say - pays for the manifest scan and
// the lockfile graph once rather than once per package.
pub struct Locator {
    decls: Decls,
    parents: BTreeMap<String, BTreeSet<String>>,
}

impl Locator {
    pub fn build(src: &dyn Source) -> Locator {
        Locator {
            decls: manifest_declarations(src),
            parents: reverse_edges(src),
        }
    }

    pub fn locate(&self, pkg: &Package) -> Vec<Location> {
        locations_for(pkg, &self.decls, &self.parents)
    }
}

// fill in `locations` for every finding, so an editor can draw them in a manifest
pub fn locate(root: &Path, report: &mut AuditReport) {
    locate_with(&Cached::new(&DiskSource { root }), report);
}

pub fn locate_with(src: &dyn Source, report: &mut AuditReport) {
    let loc = Locator::build(src);
    for f in &mut report.findings {
        f.locations = loc.locate(&f.package);
    }
}

type Decls = BTreeMap<(Ecosystem, String), (String, usize)>;

fn locations_for(
    pkg: &Package,
    decls: &Decls,
    parents: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<Location> {
    let key = |n: &str| (pkg.ecosystem, n.to_ascii_lowercase());
    let mut out = Vec::new();

    // a declared package points at its own line
    if let Some((manifest, line)) = decls.get(&key(&pkg.name)) {
        out.push(Location {
            manifest: manifest.clone(),
            line: *line,
            via: pkg.name.clone(),
        });
        return out;
    }

    // otherwise walk up the lockfile graph to whatever declared it
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue = vec![pkg.name.to_ascii_lowercase()];
    while let Some(name) = queue.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        // a bounded walk - a pathological graph must not hang the scan
        if seen.len() > 4096 {
            break;
        }
        for parent in parents.get(&name).into_iter().flatten() {
            if let Some((manifest, line)) = decls.get(&key(parent)) {
                out.push(Location {
                    manifest: manifest.clone(),
                    line: *line,
                    via: parent.clone(),
                });
            } else {
                queue.push(parent.to_ascii_lowercase());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

// every name a manifest declares, with the line it is declared on
fn manifest_declarations(src: &dyn Source) -> Decls {
    let mut out: Decls = BTreeMap::new();
    for rel in src.inputs() {
        let name = base_name(&rel);
        let eco = DECLARING
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, e)| *e)
            .or_else(|| {
                (name.ends_with(".csproj") || name.ends_with(".fsproj")).then_some(Ecosystem::NuGet)
            });
        let Some(eco) = eco else { continue };
        let Some(text) = src.read(&rel) else { continue };
        for (declared, line) in declarations_in(&text, eco) {
            // the first manifest to declare a name wins, which keeps the mapping stable
            out.entry((eco, declared)).or_insert((rel.clone(), line));
        }
    }
    out
}

// names declared by this manifest text, with 1-based line numbers
fn declarations_in(text: &str, eco: Ecosystem) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut in_deps = false;

    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let t = raw.split('#').next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }

        match eco {
            Ecosystem::NuGet => {
                if t.contains("PackageReference") {
                    if let Some(n) = xml_attr(t, "Include").or_else(|| xml_attr(t, "Update")) {
                        out.push((n.to_ascii_lowercase(), line));
                    }
                }
            }
            Ecosystem::Go => {
                // `require path v1.2.3`, in a block or on its own
                let spec = t.strip_prefix("require ").unwrap_or(t);
                let mut parts = spec.split_whitespace();
                if let (Some(p), Some(v)) = (parts.next(), parts.next()) {
                    if p.contains('/') && v.starts_with('v') {
                        out.push((p.to_ascii_lowercase(), line));
                    }
                }
            }
            Ecosystem::CratesIo | Ecosystem::PyPi => {
                // a table header both switches section and can declare a name
                if let Some(h) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                    let h = h.trim();
                    let lower = h.to_ascii_lowercase();
                    in_deps = lower.ends_with("dependencies")
                        || lower == "packages"
                        || lower == "dev-packages";
                    if let Some((kind, n)) = h.split_once('.') {
                        if kind.to_ascii_lowercase().ends_with("dependencies") {
                            out.push((n.trim_matches('"').to_ascii_lowercase(), line));
                        }
                    }
                    continue;
                }
                // a pep 621 / requirements entry is a bare string
                if t.starts_with('"') || t.starts_with('\'') {
                    if let Some(n) = t.trim_matches(|c| c == '"' || c == '\'' || c == ',').split(|c: char| "=<>!~[;( ".contains(c)).next() {
                        if !n.is_empty() && n.chars().next().is_some_and(|c| c.is_alphanumeric()) {
                            out.push((n.to_ascii_lowercase(), line));
                        }
                    }
                    continue;
                }
                if in_deps || eco == Ecosystem::PyPi {
                    if let Some((n, _)) = t.split_once('=') {
                        let n = n.trim().trim_matches('"');
                        if !n.is_empty() && !n.contains(' ') {
                            out.push((n.to_ascii_lowercase(), line));
                        }
                    }
                }
            }
            Ecosystem::Npm => {
                // `"lodash": "^4.17.15"` - a quoted key with a string value
                let Some(rest) = t.strip_prefix('"') else {
                    continue;
                };
                let Some(end) = rest.find('"') else { continue };
                let key = &rest[..end];
                let after = rest[end + 1..].trim_start();
                if after.starts_with(':') && !key.is_empty() {
                    out.push((key.to_ascii_lowercase(), line));
                }
            }
        }
    }
    out
}

// child -> the packages that require it, from whichever lockfiles record edges
fn reverse_edges(src: &dyn Source) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rel in src.inputs() {
        let name = base_name(&rel);
        if !matches!(name, "Cargo.lock" | "package-lock.json") {
            continue;
        }
        let Some(text) = src.read(&rel) else { continue };
        match name {
            "Cargo.lock" => cargo_edges(&text, &mut out),
            _ => npm_edges(&text, &mut out),
        }
    }
    out
}

// `dependencies = [ "b", "c 1.0" ]` inside each `[[package]]` block
fn cargo_edges(text: &str, out: &mut BTreeMap<String, BTreeSet<String>>) {
    let mut current: Option<String> = None;
    let mut in_deps = false;
    for line in text.lines() {
        let t = line.trim();
        if t == "[[package]]" {
            current = None;
            in_deps = false;
            continue;
        }
        if let Some(v) = t.strip_prefix("name = ") {
            current = Some(v.trim().trim_matches('"').to_ascii_lowercase());
            continue;
        }
        if t.starts_with("dependencies = [") {
            in_deps = true;
            continue;
        }
        if in_deps {
            if t == "]" {
                in_deps = false;
                continue;
            }
            // an entry is `"name"` or `"name version"`
            let child = t.trim_matches(|c| c == '"' || c == ',').trim();
            if let (Some(parent), Some(first)) = (current.as_ref(), child.split_whitespace().next())
            {
                if !first.is_empty() {
                    out.entry(first.to_ascii_lowercase())
                        .or_default()
                        .insert(parent.clone());
                }
            }
        }
    }
}

// v2/v3 record each install path's own `dependencies` map
fn npm_edges(text: &str, out: &mut BTreeMap<String, BTreeSet<String>>) {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let Some(map) = doc.get("packages").and_then(|v| v.as_object()) else {
        return;
    };
    for (path, entry) in map {
        let parent = match path.rfind("node_modules/") {
            Some(i) => path[i + "node_modules/".len()..].to_ascii_lowercase(),
            // the root entry's dependencies are the direct ones, already declared
            None => continue,
        };
        for kind in ["dependencies", "peerDependencies", "optionalDependencies"] {
            let Some(deps) = entry.get(kind).and_then(|v| v.as_object()) else {
                continue;
            };
            for child in deps.keys() {
                out.entry(child.to_ascii_lowercase())
                    .or_default()
                    .insert(parent.clone());
            }
        }
    }
}
