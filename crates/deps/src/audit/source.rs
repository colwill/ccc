use crate::git::git_out;
use ignore::WalkBuilder;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

// how deep to look for lockfiles - deep enough for a monorepo package, not a full tree walk
const MAX_LOCKFILE_DEPTH: usize = 5;

// lockfiles, which pin exact versions
const LOCK_NAMES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "go.sum",
    "requirements.txt",
    "poetry.lock",
    "Pipfile.lock",
    "uv.lock",
    "pdm.lock",
    "packages.lock.json",
];

// manifests, which declare ranges - present only so an unpinned project is reported
pub(super) const MANIFEST_NAMES: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "go.mod",
    "pyproject.toml",
    "Pipfile",
];

// A resolution needs text, not a filesystem. Reading a committed tree through
// the same parsers is what lets a caller compare two sides of a branch without
// one of them being whatever happens to sit on disk right now.
pub trait Source {
    // every lockfile and manifest path this source holds, relative to the root
    fn inputs(&self) -> Vec<String>;
    fn read(&self, rel: &str) -> Option<String>;
}

pub struct DiskSource<'a> {
    pub root: &'a Path,
}

impl Source for DiskSource<'_> {
    fn inputs(&self) -> Vec<String> {
        let mut out = Vec::new();
        let walk = WalkBuilder::new(self.root)
            .max_depth(Some(MAX_LOCKFILE_DEPTH))
            // a manifest under `.github/` or `.devcontainer/` is tooling, not the project
            .hidden(true)
            .git_ignore(true)
            .filter_entry(|e| !is_vendored(e.file_name().to_str().unwrap_or("")))
            .build();
        for entry in walk.flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            if entry.file_name().to_str().is_some_and(is_input_name) {
                out.push(rel_of(self.root, entry.path()));
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(rel)).ok()
    }
}

// A source that lists its inputs once. A resolution, its manifest declarations
// and its lockfile graph are three passes over the same file set, and a walk
// per pass is two walks too many.
pub struct Cached<'a> {
    inner: &'a dyn Source,
    inputs: Mutex<Option<Vec<String>>>,
}

impl<'a> Cached<'a> {
    pub fn new(inner: &'a dyn Source) -> Cached<'a> {
        Cached {
            inner,
            inputs: Mutex::new(None),
        }
    }
}

impl Source for Cached<'_> {
    fn inputs(&self) -> Vec<String> {
        let mut slot = self.inputs.lock().unwrap_or_else(|p| p.into_inner());
        slot.get_or_insert_with(|| self.inner.inputs()).clone()
    }

    fn read(&self, rel: &str) -> Option<String> {
        self.inner.read(rel)
    }
}

// a committed tree, read with `git show <sha>:<rel>`
pub struct GitSource<'a> {
    root: &'a Path,
    sha: &'a str,
    // `root` may sit below the repository root, and git speaks repo-relative
    prefix: String,
    // several passes read the same lockfile; one `git show` per blob is enough
    blobs: Mutex<BTreeMap<String, Option<String>>>,
}

impl<'a> GitSource<'a> {
    pub fn new(root: &'a Path, sha: &'a str) -> GitSource<'a> {
        GitSource {
            root,
            sha,
            prefix: git_prefix(root),
            blobs: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Source for GitSource<'_> {
    fn inputs(&self) -> Vec<String> {
        let Some(raw) = git_out(self.root, &["ls-tree", "-r", "--name-only", "-z", self.sha])
        else {
            return Vec::new();
        };
        let mut out: Vec<String> = raw
            .split('\0')
            .filter(|s| !s.is_empty())
            .filter_map(|full| full.strip_prefix(self.prefix.as_str()))
            .filter(|rel| is_input_name(base_name(rel)))
            // the same exclusions the disk walk makes, and for the same reasons
            .filter(|rel| {
                !rel.split('/').any(is_vendored)
                    && rel.split('/').count() <= MAX_LOCKFILE_DEPTH
                    && !ccc_core::paths::is_dotfile(rel)
            })
            .map(str::to_string)
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn read(&self, rel: &str) -> Option<String> {
        let mut blobs = self.blobs.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(hit) = blobs.get(rel) {
            return hit.clone();
        }
        let spec = format!("{}:{}{rel}", self.sha, self.prefix);
        let text = git_out(self.root, &["show", &spec]);
        blobs.insert(rel.to_string(), text.clone());
        text
    }
}

// where `root` sits inside its repository, "" at the top
fn git_prefix(root: &Path) -> String {
    git_out(root, &["rev-parse", "--show-prefix"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

// a lockfile inside a dependency tree describes that dependency, not us
fn is_vendored(name: &str) -> bool {
    matches!(name, "node_modules" | "target" | "vendor" | ".git")
}

// the file names a resolution reads: lockfiles, and the manifests beside them
pub fn is_input_name(name: &str) -> bool {
    LOCK_NAMES.contains(&name)
        || MANIFEST_NAMES.contains(&name)
        || name.ends_with(".csproj")
        || name.ends_with(".fsproj")
}

pub(super) fn is_lock_name(name: &str) -> bool {
    LOCK_NAMES.contains(&name) || name.ends_with(".csproj") || name.ends_with(".fsproj")
}

pub(crate) fn base_name(rel: &str) -> &str {
    match rel.rfind('/') {
        Some(i) => &rel[i + 1..],
        None => rel,
    }
}

// join a root-relative directory and a file name, "" being the root itself
pub(crate) fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

// the directory part of a repo-relative file path, "" at the root
pub(crate) fn rel_dir_of(rel: &str) -> String {
    match rel.rfind('/') {
        Some(i) => rel[..i].to_string(),
        None => String::new(),
    }
}
