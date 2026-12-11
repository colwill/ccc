// A project's identity, read off its manifest: the package name a Cargo.toml or package.json gives, a go.mod's
// module path. `ccc changes` names each project by it, and a test command names the crate it runs by it.
use serde_json::Value;

// package name from a manifest, parsed narrowly enough not to need a toml or
// json dependency
pub fn manifest_identity(file: &str, text: &str) -> Option<String> {
    match file {
        "go.mod" => text
            .lines()
            .map(str::trim)
            .find_map(|l| l.strip_prefix("module "))
            .map(|m| m.trim().to_string()),
        "Cargo.toml" => {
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
        "package.json" => {
            let v: Value = serde_json::from_str(text).ok()?;
            v.get("name")?.as_str().map(str::to_string)
        }
        _ => None,
    }
}
