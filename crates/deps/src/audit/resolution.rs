use super::lockfiles::{
    parse_go_sum, parse_msbuild_project, parse_nuget_lock, parse_package_lock, parse_pipfile_lock,
    parse_pnpm_lock, parse_requirements, parse_toml_lock, parse_yarn_lock,
};
use super::source::{base_name, is_lock_name, join_rel, rel_dir_of, DiskSource, Source, MANIFEST_NAMES};
use super::{AuditReport, Ecosystem, Package, Unresolved};
use std::collections::BTreeSet;
use std::path::Path;

// find every lockfile under `root` and resolve it to exact packages
pub fn resolve(root: &Path) -> AuditReport {
    resolve_with(&DiskSource { root })
}

// the same resolution against any source, so a committed tree and a working
// tree go through one code path rather than two that can drift apart
pub fn resolve_with(src: &dyn Source) -> AuditReport {
    let mut packages: Vec<Package> = Vec::new();
    let mut lockfiles: Vec<String> = Vec::new();
    let mut unresolved: Vec<Unresolved> = Vec::new();
    let inputs = src.inputs();
    let present: BTreeSet<&str> = inputs.iter().map(String::as_str).collect();

    for rel in inputs.iter().filter(|r| is_lock_name(base_name(r))) {
        let Some(text) = src.read(rel) else { continue };
        let dir = rel_dir_of(rel);
        let name = base_name(rel);

        let found = match name {
            "Cargo.lock" => {
                parse_toml_lock(&text, rel, Ecosystem::CratesIo, &direct_cargo(src, &dir))
            }
            "package-lock.json" => parse_package_lock(&text, rel, &direct_npm(src, &dir)),
            "yarn.lock" => parse_yarn_lock(&text, rel, &direct_npm(src, &dir)),
            "pnpm-lock.yaml" => parse_pnpm_lock(&text, rel, &direct_npm(src, &dir)),
            "go.sum" => parse_go_sum(&text, rel, &direct_go(src, &dir)),
            "poetry.lock" | "uv.lock" | "pdm.lock" => {
                parse_toml_lock(&text, rel, Ecosystem::PyPi, &direct_python(src, &dir))
            }
            "Pipfile.lock" => parse_pipfile_lock(&text, rel),
            "packages.lock.json" => parse_nuget_lock(&text, rel),
            "requirements.txt" => {
                let (found, skipped) = parse_requirements(&text, rel);
                if skipped > 0 {
                    unresolved.push(Unresolved {
                        manifest: rel.clone(),
                        reason: format!(
                            "{skipped} requirement(s) are ranges rather than `==` pins, so no \
                             version could be matched - lock them with `pip freeze` or `pip-compile`"
                        ),
                    });
                }
                found
            }
            _ if name.ends_with(".csproj") || name.ends_with(".fsproj") => {
                // only when no packages.lock.json in the same directory already pinned it
                if present.contains(join_rel(&dir, "packages.lock.json").as_str()) {
                    Vec::new()
                } else {
                    let (found, skipped) = parse_msbuild_project(&text, rel);
                    if skipped > 0 {
                        unresolved.push(Unresolved {
                            manifest: rel.clone(),
                            reason: format!(
                                "{skipped} PackageReference(s) use a version range rather than an \
                                 exact version - enable NuGet lockfiles with \
                                 RestorePackagesWithLockFile for the transitive closure"
                            ),
                        });
                    }
                    found
                }
            }
            _ => Vec::new(),
        };

        if found.is_empty() {
            continue;
        }
        lockfiles.push(rel.clone());
        packages.extend(found);
    }

    // a manifest whose ecosystem produced nothing means this project was never resolved
    for rel in inputs.iter().filter(|r| MANIFEST_NAMES.contains(&base_name(r))) {
        let (eco, want) = match base_name(rel) {
            "Cargo.toml" => (Ecosystem::CratesIo, "Cargo.lock (`cargo generate-lockfile`)"),
            "package.json" => (
                Ecosystem::Npm,
                "package-lock.json, yarn.lock or pnpm-lock.yaml (`npm install`)",
            ),
            "go.mod" => (Ecosystem::Go, "go.sum (`go mod download`)"),
            "pyproject.toml" | "Pipfile" => (
                Ecosystem::PyPi,
                "poetry.lock, uv.lock, pdm.lock or Pipfile.lock",
            ),
            _ => continue,
        };
        let dir_rel = rel_dir_of(rel);
        let covered = packages
            .iter()
            .any(|p| p.ecosystem == eco && rel_dir_of(&p.lockfile) == dir_rel);
        if !covered {
            unresolved.push(Unresolved {
                manifest: rel.clone(),
                reason: format!("no lockfile beside it - versions come from {want}"),
            });
        }
    }

    packages.sort();
    packages.dedup_by(|a, b| a.key() == b.key());
    lockfiles.sort();
    unresolved.sort_by(|a, b| a.manifest.cmp(&b.manifest));
    unresolved.dedup_by(|a, b| a.manifest == b.manifest);

    AuditReport {
        packages,
        findings: Vec::new(),
        lockfiles,
        unresolved,
        assessed: false,
        error: None,
    }
}

// names a manifest declares, used only to mark a resolved package as direct
fn direct_cargo(src: &dyn Source, dir: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(text) = src.read(&join_rel(dir, "Cargo.toml")) else {
        return out;
    };
    let mut in_deps = false;
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if let Some(h) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let h = h.trim();
            in_deps = h.ends_with("dependencies");
            // `[dependencies.serde]` declares one by section name
            if let Some((kind, name)) = h.split_once('.') {
                if kind.ends_with("dependencies") {
                    out.insert(name.trim_matches('"').to_string());
                }
            }
            continue;
        }
        if !in_deps {
            continue;
        }
        if let Some((name, _)) = t.split_once('=') {
            let name = name.trim().trim_matches('"');
            if !name.is_empty() {
                out.insert(name.to_string());
            }
        }
    }
    out
}

fn direct_npm(src: &dyn Source, dir: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(text) = src.read(&join_rel(dir, "package.json")) else {
        return out;
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    for kind in ["dependencies", "devDependencies", "optionalDependencies"] {
        if let Some(map) = doc.get(kind).and_then(|v| v.as_object()) {
            out.extend(map.keys().cloned());
        }
    }
    out
}

// pyproject and Pipfile both list what was asked for, whatever tool locked it
fn direct_python(src: &dyn Source, dir: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for file in ["pyproject.toml", "Pipfile"] {
        let Some(text) = src.read(&join_rel(dir, file)) else {
            continue;
        };
        let mut in_deps = false;
        for line in text.lines() {
            let t = line.split('#').next().unwrap_or("").trim();
            if let Some(h) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                let h = h.trim().to_ascii_lowercase();
                in_deps = h.contains("dependencies") || h == "packages" || h == "dev-packages";
                continue;
            }
            // `dependencies = ["flask>=2", ...]` in [project]
            if t.starts_with("dependencies = [") || (in_deps && t.starts_with('"')) {
                for chunk in t.split('"').filter(|c| !c.trim().is_empty()) {
                    let name = chunk
                        .split(|c: char| "=<>!~[;(".contains(c))
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !name.is_empty() && name.chars().next().is_some_and(|c| c.is_alphanumeric()) {
                        out.insert(name.to_ascii_lowercase());
                    }
                }
                continue;
            }
            if !in_deps {
                continue;
            }
            if let Some((name, _)) = t.split_once('=') {
                let name = name.trim().trim_matches('"');
                if !name.is_empty() {
                    out.insert(name.to_ascii_lowercase());
                }
            }
        }
    }
    out
}

fn direct_go(src: &dyn Source, dir: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(text) = src.read(&join_rel(dir, "go.mod")) else {
        return out;
    };
    let mut in_block = false;
    for line in text.lines() {
        let t = line.split("//").next().unwrap_or("").trim();
        if t.starts_with("require (") {
            in_block = true;
            continue;
        }
        if in_block && t == ")" {
            in_block = false;
            continue;
        }
        let spec = if in_block {
            t
        } else {
            match t.strip_prefix("require ") {
                Some(s) => s.trim(),
                None => continue,
            }
        };
        if let Some(path) = spec.split_whitespace().next() {
            if !path.is_empty() {
                out.insert(path.to_string());
            }
        }
    }
    out
}
