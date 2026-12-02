use super::*;

// package name from a root Cargo.toml, if any - the name code uses to
// qualify calls through the crate facade
pub(super) fn cargo_package_name(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_package = t == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(v) = t.strip_prefix("name").map(str::trim_start) {
            if let Some(v) = v.strip_prefix('=') {
                return Some(v.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

// one externally declared package, straight from a manifest
#[derive(Debug, Clone)]
pub(super) struct ExternalDep {
    pub(super) name: String,
    pub(super) version: Option<String>,
    // dependencies | dev-dependencies | build-dependencies | ...
    pub(super) kind: String,
    manifest: String,
}

impl ExternalDep {
    pub(super) fn json(&self) -> Value {
        json!({
            "name": self.name,
            "version": self.version,
            "kind": self.kind,
            "manifest": self.manifest,
        })
    }
}

// `"1.0"` or `{ version = "0.4", features = [..] }` -> the version string
fn toml_version(rest: &str) -> Option<String> {
    let r = rest.trim();
    let tail = match r.strip_prefix('{') {
        Some(inner) => &inner[inner.find("version")? + "version".len()..],
        None => r,
    };
    tail.split('"').nth(1).map(str::to_string)
}

// Declared dependencies from whatever manifests the root carries
pub(super) fn manifest_deps(root: &Path) -> Vec<ExternalDep> {
    let mut out = Vec::new();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).ok();

    if let Some(text) = read("Cargo.toml") {
        let mut section = String::new();
        for line in text.lines() {
            let t = line.split('#').next().unwrap_or("").trim();
            if let Some(h) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = h.trim().to_string();
                // `[dependencies.serde]` declares one dependency by section name
                if let Some((kind, name)) = section.split_once('.') {
                    if is_cargo_dep_section(kind) && !name.contains('.') {
                        out.push(ExternalDep {
                            name: name.trim_matches('"').to_string(),
                            version: None,
                            kind: kind.to_string(),
                            manifest: "Cargo.toml".into(),
                        });
                    }
                }
                continue;
            }
            let kind = section.rsplit('.').next().unwrap_or("");
            if !is_cargo_dep_section(kind) {
                continue;
            }
            let Some((name, rest)) = t.split_once('=') else {
                continue;
            };
            let name = name.trim().trim_matches('"');
            if name.is_empty() {
                continue;
            }
            out.push(ExternalDep {
                name: name.to_string(),
                version: toml_version(rest),
                kind: kind.to_string(),
                manifest: "Cargo.toml".into(),
            });
        }
    }

    // package.json: the two dependency objects, scanned as `"name": "range"`
    if let Some(text) = read("package.json") {
        for kind in ["dependencies", "devDependencies"] {
            let Some(start) = text.find(&format!("\"{kind}\"")) else {
                continue;
            };
            let Some(open) = text[start..].find('{').map(|i| start + i + 1) else {
                continue;
            };
            let Some(close) = text[open..].find('}').map(|i| open + i) else {
                continue;
            };
            for entry in text[open..close].split(',') {
                let Some((name, range)) = entry.split_once(':') else {
                    continue;
                };
                let name = name.trim().trim_matches('"');
                if name.is_empty() {
                    continue;
                }
                out.push(ExternalDep {
                    name: name.to_string(),
                    version: Some(range.trim().trim_matches('"').to_string()),
                    kind: kind.to_string(),
                    manifest: "package.json".into(),
                });
            }
        }
    }

    // go.mod: `require path v1.2.3`, single line or block
    if let Some(text) = read("go.mod") {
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
            let mut parts = spec.split_whitespace();
            let (Some(path), version) = (parts.next(), parts.next()) else {
                continue;
            };
            if path.is_empty() {
                continue;
            }
            out.push(ExternalDep {
                name: path.to_string(),
                version: version.map(str::to_string),
                kind: "require".into(),
                manifest: "go.mod".into(),
            });
        }
    }

    // requirements.txt: one pinned distribution per line
    if let Some(text) = read("requirements.txt") {
        for line in text.lines() {
            let t = line.split('#').next().unwrap_or("").trim();
            if t.is_empty() || t.starts_with('-') {
                continue;
            }
            let split = t.find(|c| "=<>!~[ ;".contains(c)).unwrap_or(t.len());
            let (name, rest) = t.split_at(split);
            if name.is_empty() {
                continue;
            }
            out.push(ExternalDep {
                name: name.to_string(),
                version: (!rest.trim().is_empty()).then(|| rest.trim().to_string()),
                kind: "requirements".into(),
                manifest: "requirements.txt".into(),
            });
        }
    }

    out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.kind.cmp(&b.kind)));
    out.dedup_by(|a, b| a.name == b.name && a.kind == b.kind && a.manifest == b.manifest);
    out
}

fn is_cargo_dep_section(name: &str) -> bool {
    matches!(
        name,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    )
}
