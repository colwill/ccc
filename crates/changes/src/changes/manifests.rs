use super::detect::FIXTURE_DIRS;
use super::services::assign;
use super::UncoveredProject;
use crate::paths::path_str;
use globset::GlobSet;
use serde_json::Value;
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
}

// Every project identity a manifest declares, with the directory it governs.
// Shared by `coverage` (names alone) and `project_identities` (mapped to services).
pub fn manifest_identities(root: &Path) -> Vec<(String, String)> {
    manifest_files(root).into_iter().map(|m| (m.identity, m.dir)).collect()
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
            if path.is_dir() {
                if !name.starts_with('.') && !SKIP.contains(&name.as_str()) {
                    dirs.push(path);
                }
                continue;
            }
            if !MANIFESTS.contains(&name.as_str()) {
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
            out.push(ManifestFile { identity: id, dir: rel_dir, file });
        }
    }
    out
}

// package name from a manifest, parsed narrowly enough not to need a toml or
// json dependency
pub(super) fn manifest_identity(file: &str, text: &str) -> Option<String> {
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
