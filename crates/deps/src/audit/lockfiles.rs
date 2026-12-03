use super::{Ecosystem, Package};
use std::collections::BTreeSet;

// `[[package]]` blocks with a name and an exact version. Cargo, poetry, uv and
// pdm all write this same shape, so one parser serves four ecosystems.
pub(super) fn parse_toml_lock(
    text: &str,
    lockfile: &str,
    ecosystem: Ecosystem,
    direct: &BTreeSet<String>,
) -> Vec<Package> {
    let mut out = Vec::new();
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut dev = false;
    let mut in_package = false;

    let flush = |name: &mut Option<String>,
                 version: &mut Option<String>,
                 dev: &mut bool,
                 out: &mut Vec<Package>| {
        if let (Some(n), Some(v)) = (name.take(), version.take()) {
            let key = n.to_ascii_lowercase();
            out.push(Package {
                ecosystem,
                direct: direct.contains(&key) || direct.contains(&n),
                name: n,
                version: v,
                dev: *dev,
                lockfile: lockfile.to_string(),
            });
        }
        *dev = false;
    };

    for line in text.lines() {
        let t = line.trim();
        if t == "[[package]]" {
            flush(&mut name, &mut version, &mut dev, &mut out);
            in_package = true;
            continue;
        }
        if t.starts_with('[') && t != "[[package]]" {
            flush(&mut name, &mut version, &mut dev, &mut out);
            in_package = false;
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(v) = t.strip_prefix("name = ") {
            name = Some(v.trim().trim_matches('"').to_string());
        } else if let Some(v) = t.strip_prefix("version = ") {
            version = Some(v.trim().trim_matches('"').to_string());
        } else if let Some(v) = t.strip_prefix("category = ") {
            // poetry before 1.5 marked the group this way
            dev = v.trim().trim_matches('"') == "dev";
        } else if let Some(v) = t.strip_prefix("groups = ") {
            // poetry 1.5+ and pdm; dev only when no runtime group claims it
            let groups = v.trim();
            dev = !groups.contains("\"main\"") && !groups.contains("\"default\"");
        }
    }
    flush(&mut name, &mut version, &mut dev, &mut out);
    out
}

// npm lockfile v2/v3 keep a flat `packages` map keyed by install path; v1 nests `dependencies`
pub(super) fn parse_package_lock(text: &str, lockfile: &str, direct: &BTreeSet<String>) -> Vec<Package> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();

    if let Some(map) = doc.get("packages").and_then(|v| v.as_object()) {
        for (path, entry) in map {
            // the root project itself is not a dependency
            if path.is_empty() {
                continue;
            }
            // nested installs read `node_modules/a/node_modules/b` - the package is the last hop
            let Some(idx) = path.rfind("node_modules/") else {
                continue;
            };
            let name = &path[idx + "node_modules/".len()..];
            let Some(version) = entry.get("version").and_then(|v| v.as_str()) else {
                continue;
            };
            let dev = entry.get("dev").and_then(|v| v.as_bool()).unwrap_or(false)
                || entry
                    .get("devOptional")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            out.push(Package {
                ecosystem: Ecosystem::Npm,
                direct: direct.contains(name),
                name: name.to_string(),
                version: version.to_string(),
                dev,
                lockfile: lockfile.to_string(),
            });
        }
        return out;
    }

    // v1 fallback: walk the nested `dependencies` tree
    fn walk(
        node: &serde_json::Value,
        lockfile: &str,
        direct: &BTreeSet<String>,
        out: &mut Vec<Package>,
    ) {
        let Some(map) = node.get("dependencies").and_then(|v| v.as_object()) else {
            return;
        };
        for (name, entry) in map {
            if let Some(version) = entry.get("version").and_then(|v| v.as_str()) {
                out.push(Package {
                    ecosystem: Ecosystem::Npm,
                    direct: direct.contains(name.as_str()),
                    name: name.clone(),
                    version: version.to_string(),
                    dev: entry.get("dev").and_then(|v| v.as_bool()).unwrap_or(false),
                    lockfile: lockfile.to_string(),
                });
            }
            walk(entry, lockfile, direct, out);
        }
    }
    walk(&doc, lockfile, direct, &mut out);
    out
}

// yarn classic and berry both write `<specs>:` then an indented `version`
pub(super) fn parse_yarn_lock(text: &str, lockfile: &str, direct: &BTreeSet<String>) -> Vec<Package> {
    let mut out = Vec::new();
    let mut pending: Option<String> = None;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            pending = line
                .trim()
                .strip_suffix(':')
                .and_then(|h| h.split(',').next())
                .map(|spec| spec.trim().trim_matches('"').to_string())
                .and_then(|spec| yarn_name(&spec));
            continue;
        }
        let t = line.trim();
        let value = t
            .strip_prefix("version ")
            .or_else(|| t.strip_prefix("version: "))
            .or_else(|| t.strip_prefix("version:"));
        if let (Some(name), Some(v)) = (pending.as_ref(), value) {
            let version = v.trim().trim_matches('"').to_string();
            if !version.is_empty() {
                out.push(Package {
                    ecosystem: Ecosystem::Npm,
                    direct: direct.contains(name.as_str()),
                    name: name.clone(),
                    version,
                    // yarn does not record the group in the lockfile
                    dev: false,
                    lockfile: lockfile.to_string(),
                });
            }
            pending = None;
        }
    }
    out
}

// `pkg@^1.0.0` / `@scope/pkg@npm:^1.0.0` -> the package name
fn yarn_name(spec: &str) -> Option<String> {
    let at = spec.get(1..)?.rfind('@').map(|i| i + 1)?;
    let name = &spec[..at];
    (!name.is_empty()).then(|| name.to_string())
}

// pnpm keys the `packages` map by `name@version`, with an optional peer suffix
pub(super) fn parse_pnpm_lock(text: &str, lockfile: &str, direct: &BTreeSet<String>) -> Vec<Package> {
    let mut out = Vec::new();
    let mut in_packages = false;
    let mut pending: Option<(String, String)> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        // a blank line is not indented, but it does not end the section either
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            // `snapshots:` repeats the same set, so only `packages:` is read
            in_packages = trimmed == "packages:";
            pending = None;
            continue;
        }
        if !in_packages {
            continue;
        }
        // a key line is the only thing at two-space depth that ends in a colon
        if let Some(key) = trimmed.strip_suffix(':') {
            let key = key.trim().trim_matches('\'').trim_matches('"');
            let key = key.strip_prefix('/').unwrap_or(key);
            // drop a peer-dependency suffix: `pkg@1.0.0(react@18.0.0)`
            let key = key.split('(').next().unwrap_or(key);
            if let Some((name, version)) = pnpm_split(key) {
                pending = Some((name, version));
                if let Some((n, v)) = pending.clone() {
                    out.push(Package {
                        ecosystem: Ecosystem::Npm,
                        direct: direct.contains(n.as_str()),
                        name: n,
                        version: v,
                        dev: false,
                        lockfile: lockfile.to_string(),
                    });
                }
            }
            continue;
        }
        // `dev: true` belongs to the key above it
        if trimmed == "dev: true" {
            if let Some((n, v)) = pending.take() {
                if let Some(p) = out
                    .iter_mut()
                    .rfind(|p: &&mut Package| p.name == n && p.version == v)
                {
                    p.dev = true;
                }
            }
        }
    }
    out
}

fn pnpm_split(key: &str) -> Option<(String, String)> {
    let at = key.get(1..)?.rfind('@').map(|i| i + 1)?;
    let (name, version) = key.split_at(at);
    let version = version.strip_prefix('@')?;
    if name.is_empty() || version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((name.to_string(), version.to_string()))
}

// pipenv splits runtime and dev into two maps, each `name -> {version: "==x"}`
pub(super) fn parse_pipfile_lock(text: &str, lockfile: &str) -> Vec<Package> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (section, dev) in [("default", false), ("develop", true)] {
        let Some(map) = doc.get(section).and_then(|v| v.as_object()) else {
            continue;
        };
        for (name, entry) in map {
            let Some(version) = entry.get("version").and_then(|v| v.as_str()) else {
                continue;
            };
            let version = version.trim_start_matches('=').trim();
            if version.is_empty() {
                continue;
            }
            out.push(Package {
                ecosystem: Ecosystem::PyPi,
                // everything a Pipfile.lock names was asked for by the Pipfile
                direct: true,
                name: name.clone(),
                version: version.to_string(),
                dev,
                lockfile: lockfile.to_string(),
            });
        }
    }
    out
}

// nuget's lockfile nests by target framework, and marks each entry Direct or Transitive
pub(super) fn parse_nuget_lock(text: &str, lockfile: &str) -> Vec<Package> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(frameworks) = doc.get("dependencies").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entries in frameworks.values() {
        let Some(map) = entries.as_object() else {
            continue;
        };
        for (name, entry) in map {
            let Some(version) = entry.get("resolved").and_then(|v| v.as_str()) else {
                continue;
            };
            out.push(Package {
                ecosystem: Ecosystem::NuGet,
                direct: entry.get("type").and_then(|v| v.as_str()) == Some("Direct"),
                name: name.clone(),
                version: version.to_string(),
                dev: false,
                lockfile: lockfile.to_string(),
            });
        }
    }
    out
}

// `<PackageReference Include="X" Version="1.2.3" />` - direct dependencies only,
// and only where the version is exact rather than a range
pub(super) fn parse_msbuild_project(text: &str, lockfile: &str) -> (Vec<Package>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if !t.contains("PackageReference") {
            continue;
        }
        let Some(name) = xml_attr(t, "Include").or_else(|| xml_attr(t, "Update")) else {
            continue;
        };
        let Some(version) = xml_attr(t, "Version") else {
            // a version held in a child element or a central package file
            skipped += 1;
            continue;
        };
        // `[1.0,2.0)` and `1.*` are ranges, which pin nothing
        if version.contains(['[', ']', '(', ')', '*', ',']) {
            skipped += 1;
            continue;
        }
        out.push(Package {
            ecosystem: Ecosystem::NuGet,
            direct: true,
            name,
            version,
            dev: false,
            lockfile: lockfile.to_string(),
        });
    }
    (out, skipped)
}

pub(super) fn xml_attr(line: &str, attr: &str) -> Option<String> {
    let at = line.find(&format!("{attr}=\""))? + attr.len() + 2;
    let rest = line.get(at..)?;
    let end = rest.find('"')?;
    let value = &rest[..end];
    (!value.is_empty()).then(|| value.to_string())
}

// `module version hash` lines; the `/go.mod` rows repeat a module already listed
pub(super) fn parse_go_sum(text: &str, lockfile: &str, direct: &BTreeSet<String>) -> Vec<Package> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(version)) = (parts.next(), parts.next()) else {
            continue;
        };
        let version = version.trim_end_matches("/go.mod");
        if name.is_empty() || !version.starts_with('v') {
            continue;
        }
        out.push(Package {
            ecosystem: Ecosystem::Go,
            direct: direct.contains(name),
            name: name.to_string(),
            version: version.trim_start_matches('v').to_string(),
            dev: false,
            lockfile: lockfile.to_string(),
        });
    }
    out
}

// only `name==version` pins resolve to something an advisory can be matched against;
// the count of everything else is returned so the gap can be reported
pub(super) fn parse_requirements(text: &str, lockfile: &str) -> (Vec<Package>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if t.is_empty() || t.starts_with('-') {
            continue;
        }
        let Some((name, version)) = t.split_once("==") else {
            // a range, a url or an extras-only line: nothing to match on
            skipped += 1;
            continue;
        };
        let name = name.trim().split('[').next().unwrap_or("").trim();
        let version = version
            .trim()
            .split(|c: char| c == ' ' || c == ';')
            .next()
            .unwrap_or("");
        if name.is_empty() || version.is_empty() {
            skipped += 1;
            continue;
        }
        out.push(Package {
            ecosystem: Ecosystem::PyPi,
            name: name.to_string(),
            version: version.to_string(),
            // a requirements file is the manifest, so everything in it is declared
            direct: true,
            dev: false,
            lockfile: lockfile.to_string(),
        });
    }
    (out, skipped)
}
