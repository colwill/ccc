use std::path::Path;

// a path as the map and its reports spell it: `/`-separated on every platform
pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

// Is `rel` a dotfile, or inside a dot-directory (`.env`, `.github/ci.yml`)? ccc never reads these - tooling
// and local state, not source - so paths from git are checked here; only the secrets scan reads `.env`.
pub fn is_dotfile(rel: &str) -> bool {
    rel.split(['/', '\\']).any(|c| c.starts_with('.') && c != "." && c != "..")
}

// identifier-ish segments of an import path
pub fn module_segments(module: &str) -> impl Iterator<Item = &str> {
    module
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .filter(|s| !s.is_empty())
}

// Does an import path name a project? A go module path by prefix (`github.com/acme/billing/pkg/money`
// under `github.com/acme/billing`), a crate / npm package by its first segment.
pub fn names_project(module: &str, id: &str) -> bool {
    if module == id || module.starts_with(&format!("{id}/")) {
        return true;
    }
    // crate names appear underscored in code (`my-crate` -> `my_crate`)
    let normalized = id.replace('-', "_");
    module_segments(module).any(|seg| seg == id || seg == normalized)
}
