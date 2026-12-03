mod compose;
mod explain;
mod manifest;
#[cfg(test)]
mod tests;

use crate::conventions::is_test_path;
use crate::languages::Language;
use crate::paths::path_str;
use crate::scan::{BUILD_DIRS, SKIP_DIRS};
use anyhow::{bail, Result};
use ignore::WalkBuilder;
use manifest::Manifest;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// directories whose children are projects of their own
const CONTAINERS: &[&str] = &[
    "apps", "cmd", "crates", "extensions", "functions", "lambdas", "libs", "microservices",
    "modules", "packages", "pkg", "plugins", "projects", "services", "tools", "workers",
];
// containers whose children are deployed
const SERVICE_CONTAINERS: &[&str] =
    &["apps", "functions", "lambdas", "microservices", "services", "workers"];
// directories a project keeps its own code and tests in
const OWN_DIRS: &[&str] = &[
    "src", "lib", "app", "include", "internal", "test", "tests", "spec", "specs", "bench",
    "benches", "example", "examples",
];
const TOOL_DIRS: &[&str] = &["tools", "scripts", "hack", "ci", "bin", "devtools"];
const TEST_DIRS: &[&str] = &[
    "e2e", "integration", "integration-tests", "integration_tests", "acceptance", "end-to-end",
    "system-tests", "smoke",
];
// a manifest under one of these is test data, not a project
pub(super) const FIXTURE_DIRS: &[&str] =
    &["testdata", "fixtures", "__fixtures__", "test-fixtures", "test_fixtures"];
// no real manifest is this big
const MAX_MANIFEST_BYTES: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    // deployed: a Dockerfile, a compose build, a server manifest, or a services/ directory
    Service,
    // called by other code, run by nothing
    Library,
    // a program nothing deploys: a CLI, a script directory
    Tool,
    // a suite that drives the others
    Tests,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Service => "service",
            Kind::Library => "library",
            Kind::Tool => "tool",
            Kind::Tests => "tests",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Unit {
    pub name: String,
    pub kind: Kind,
    // bare paths, none inside another service's
    pub patterns: Vec<String>,
    // source files ccc reads, by language
    pub languages: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    // each decision behind this service, in the order it was made
    pub why: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Layout {
    pub monorepo: bool,
    // high: a workspace file or several manifests; medium: a directory of
    // projects or several deploy files; low: neither
    pub confidence: &'static str,
    pub reasons: Vec<String>,
}

// a dependency the tree shows and the code can't: a call over the network
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Relative {
    pub from: String,
    pub to: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub layout: Layout,
    // source files ccc reads, by language, across the tree
    pub languages: BTreeMap<String, usize>,
    pub services: Vec<Unit>,
    // suggested, never written: a person confirms each one
    pub relatives: Vec<Relative>,
    // what was looked at and kept out of the map, and why
    pub left_out: Vec<String>,
}

impl Plan {
    // the `services` block of the map
    pub fn map(&self) -> BTreeMap<String, Vec<String>> {
        self.services.iter().map(|u| (u.name.clone(), u.patterns.clone())).collect()
    }

    // the suggested relatives as a map.json `relatives` block
    pub fn relatives_map(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in &self.relatives {
            out.entry(r.from.clone()).or_default().push(r.to.clone());
        }
        out
    }

    // the map `ccc init` writes: services only, relatives left for a person
    pub fn map_json(&self) -> String {
        // a struct, not `json!`, so `services` comes first as people read it
        #[derive(Serialize)]
        struct MapFile {
            services: BTreeMap<String, Vec<String>>,
            relatives: BTreeMap<String, Vec<String>>,
        }
        let out = MapFile { services: self.map(), relatives: BTreeMap::new() };
        let text = serde_json::to_string_pretty(&out).unwrap_or_default();
        format!("{text}\n")
    }
}

// Work out a service map for the tree under `root`.
pub fn detect(root: &Path) -> Result<Plan> {
    if !root.is_dir() {
        bail!("{} is not a directory", root.display());
    }
    Ok(plan(&walk(root)))
}

#[derive(Default)]
struct Tree {
    sources: Vec<(String, Language)>,
    manifests: Vec<Manifest>,
    // Dockerfiles and the like: a directory someone deploys
    deploys: Vec<String>,
    composes: Vec<(String, Vec<compose::Service>)>,
    // manifests under test-data directories
    fixtures: Vec<String>,
}

impl Tree {
    fn files(&self) -> BTreeSet<&str> {
        let mut out: BTreeSet<&str> = self.sources.iter().map(|(f, _)| f.as_str()).collect();
        out.extend(self.manifests.iter().map(|m| m.file.as_str()));
        out.extend(self.deploys.iter().map(String::as_str));
        out.extend(self.composes.iter().map(|(f, _)| f.as_str()));
        out.extend(self.fixtures.iter().map(String::as_str));
        out
    }
}

// one pass over the tree, skipping what `scan` skips and every build directory: a vendored dependency's
// manifest is not a service of this project, even where the map reads its code
fn walk(root: &Path) -> Tree {
    let mut tree = Tree::default();
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .parents(false)
        .git_global(false)
        .filter_entry(|e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            let name = e.file_name().to_string_lossy();
            !is_dir || !(SKIP_DIRS.contains(&name.as_ref()) || BUILD_DIRS.contains(&name.as_ref()))
        })
        .build();
    for dent in walker.flatten() {
        if !dent.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = dent.path();
        let Ok(rel) = path.strip_prefix(root) else { continue };
        let rel = path_str(rel);
        let name = dent.file_name().to_string_lossy().to_string();
        if let Some(lang) = Language::from_path(path) {
            tree.sources.push((rel, lang));
        } else if manifest::is_manifest(&name) {
            if rel.split('/').any(|c| FIXTURE_DIRS.contains(&c)) {
                tree.fixtures.push(rel);
                continue;
            }
            let small = dent.metadata().is_ok_and(|m| m.len() <= MAX_MANIFEST_BYTES);
            let text = if small { fs::read_to_string(path).unwrap_or_default() } else { String::new() };
            tree.manifests.push(manifest::read(&rel, &name, &text));
        } else if is_deploy_file(&name) {
            tree.deploys.push(rel);
        } else if is_compose_file(&name) {
            let text = fs::read_to_string(path).unwrap_or_default();
            tree.composes.push((rel, compose::parse(&text)));
        }
    }
    tree.sources.sort_by(|a, b| a.0.cmp(&b.0));
    tree.manifests.sort_by(|a, b| a.file.cmp(&b.file));
    tree.deploys.sort();
    tree.composes.sort_by(|a, b| a.0.cmp(&b.0));
    tree.fixtures.sort();
    tree
}

fn is_deploy_file(name: &str) -> bool {
    matches!(
        name,
        "Dockerfile" | "Containerfile" | "Procfile" | "fly.toml" | "serverless.yml" | "serverless.yaml"
    ) || name.starts_with("Dockerfile.")
        || name.ends_with(".Dockerfile")
        || name.ends_with(".dockerfile")
}

fn is_compose_file(name: &str) -> bool {
    (name.ends_with(".yml") || name.ends_with(".yaml"))
        && (name.starts_with("docker-compose") || name.starts_with("compose."))
}

// a source file whose presence says its project builds a program
fn runs_hint(rel: &str) -> bool {
    let name = base_name(rel);
    matches!(name, "main.go" | "__main__.py" | "manage.py" | "Program.cs")
        || rel == "src/main.rs"
        || rel.ends_with("/src/main.rs")
        || rel.starts_with("src/bin/")
        || rel.contains("/src/bin/")
}

fn dir_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(d, _)| d)
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// `path` is `dir` or sits under it
fn under(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path == dir
        || (path.starts_with(dir) && path.as_bytes().get(dir.len()) == Some(&b'/'))
}

// the deepest project below the root that holds `path`
fn owner<'a>(roots: &'a BTreeSet<String>, path: &str) -> Option<&'a str> {
    let mut d = dir_of(path);
    while !d.is_empty() {
        if let Some(r) = roots.get(d) {
            return Some(r.as_str());
        }
        d = dir_of(d);
    }
    None
}

// Bare paths covering `dir` and everything under it except the projects nested in it:
// `dir` itself when none is, otherwise its children, walked down only as far as those force.
fn cover(dir: &str, roots: &BTreeSet<String>, files: &BTreeSet<&str>) -> Vec<String> {
    let prefix = format!("{dir}/");
    let nested = roots.range(prefix.clone()..).take_while(|r| r.starts_with(&prefix)).next();
    if nested.is_none() {
        return vec![dir.to_string()];
    }
    let mut out = Vec::new();
    let mut children = BTreeSet::new();
    for f in files.range(prefix.as_str()..).take_while(|f| f.starts_with(&prefix)) {
        match f[prefix.len()..].split_once('/') {
            None => out.push(f.to_string()),
            Some((child, _)) => {
                children.insert(format!("{prefix}{child}"));
            }
        }
    }
    for c in children {
        if !roots.contains(&c) {
            out.extend(cover(&c, roots, files));
        }
    }
    out.sort();
    out
}

// the short name a project's identity gives its service:
// `example.com/shop/billing/v2` -> `billing`, `@acme/web` -> `web`
fn short_name(identity: &str) -> String {
    let mut segs: Vec<&str> = identity.split('/').filter(|s| !s.is_empty()).collect();
    let major = |s: &str| s.len() > 1 && s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit());
    if segs.len() > 1 && segs.last().is_some_and(|s| major(s)) {
        segs.pop();
    }
    segs.last().map(|s| s.trim_start_matches('@').to_string()).unwrap_or_default()
}

// a service in the making, before names are settled and evidence weighed
#[derive(Default)]
struct Draft {
    // the directory it is named and classified by; None for the root project
    base: Option<String>,
    // the container directory it sits in
    container: Option<String>,
    candidate: String,
    patterns: Vec<String>,
    manifest: Option<String>,
    identity: Option<String>,
    why: Vec<String>,
    ev: Evidence,
}

#[derive(Default)]
struct Evidence {
    sources: usize,
    tests: usize,
    languages: BTreeMap<String, usize>,
    deploys: Vec<String>,
    builds: Vec<String>,
    serves: Vec<String>,
    runs: Vec<String>,
}

fn plan(tree: &Tree) -> Plan {
    let files = tree.files();
    let mut left_out = Vec::new();

    // projects: directories with a manifest that declares one
    let mut by_dir: BTreeMap<&str, Vec<&Manifest>> = BTreeMap::new();
    for m in &tree.manifests {
        by_dir.entry(dir_of(&m.file)).or_default().push(m);
    }
    let is_project = |d: &str| by_dir.get(d).is_some_and(|ms| ms.iter().any(|m| m.project));
    let roots: BTreeSet<String> =
        by_dir.keys().filter(|d| !d.is_empty() && is_project(d)).map(|d| d.to_string()).collect();
    let workspace: Vec<String> = tree.manifests.iter().filter_map(|m| m.workspace.clone()).collect();
    for m in &tree.manifests {
        if m.workspace.is_some() && !is_project(dir_of(&m.file)) {
            left_out.push(format!("{}: ties projects together and holds no code of its own", m.file));
        }
    }
    if !tree.fixtures.is_empty() {
        let shown: Vec<&str> = tree.fixtures.iter().take(3).map(String::as_str).collect();
        let more = if tree.fixtures.len() > 3 { ", ..." } else { "" };
        left_out.push(format!(
            "{} manifest(s) in test-data directories are fixtures, not projects: {}{more}",
            tree.fixtures.len(),
            shown.join(", ")
        ));
    }

    let mut drafts: Vec<Draft> = Vec::new();
    // below the root: one service per project
    for d in &roots {
        let ms = &by_dir[d.as_str()];
        let lead = ms
            .iter()
            .find(|m| m.project && m.identity.is_some())
            .or_else(|| ms.iter().find(|m| m.project))
            .expect("a root has a project manifest");
        let parent = dir_of(d);
        let container =
            (!parent.is_empty() && CONTAINERS.contains(&base_name(parent))).then(|| parent.to_string());
        let mut why = vec![match &lead.identity {
            Some(id) => format!("{} declares `{id}`", lead.file),
            None => format!("{} makes it a project", lead.file),
        }];
        let inner: Vec<&str> = roots.iter().filter(|r| *r != d && under(r, d)).map(String::as_str).collect();
        if !inner.is_empty() {
            why.push(format!("leaves out {}: a project of its own", inner.join(", ")));
        }
        drafts.push(Draft {
            base: Some(d.clone()),
            container,
            candidate: lead.identity.as_deref().map(short_name).unwrap_or_else(|| base_name(d).to_string()),
            patterns: cover(d, &roots, &files),
            manifest: Some(lead.file.clone()),
            identity: lead.identity.clone(),
            why,
            ..Draft::default()
        });
    }

    // the root level: source files no project below the root holds
    let mut loose: Vec<&str> = Vec::new();
    let mut tops: BTreeMap<&str, Vec<&(String, Language)>> = BTreeMap::new();
    for s in &tree.sources {
        if owner(&roots, &s.0).is_some() {
            continue;
        }
        match s.0.split_once('/') {
            None => loose.push(&s.0),
            Some((t, _)) => tops.entry(t).or_default().push(s),
        }
    }
    // a container's children with code of their own, and its loose files
    let group = |t: &str| {
        let mut children: BTreeMap<&str, usize> = BTreeMap::new();
        let mut direct: Vec<String> = Vec::new();
        for (rel, _) in tops.get(t).into_iter().flatten() {
            match rel[t.len() + 1..].split_once('/') {
                Some((c, _)) => *children.entry(c).or_default() += 1,
                None => direct.push(rel.to_string()),
            }
        }
        (children, direct)
    };
    let nested_in = |t: &str| roots.iter().filter(|r| dir_of(r) == t).count();
    let containers: Vec<&str> = tops.keys().copied().filter(|t| CONTAINERS.contains(t)).collect();
    // a container holding two or more projects is evidence the repository holds several
    let mut split: BTreeMap<&str, usize> = BTreeMap::new();
    for t in &containers {
        let (children, _) = group(t);
        let n = children.len() + nested_in(t);
        if !children.is_empty() && n >= 2 {
            split.insert(t, n);
        }
    }
    let deploy_dirs: BTreeSet<&str> = tree.deploys.iter().map(|d| dir_of(d)).collect();
    let layout = layout(&workspace, roots.len(), &split, deploy_dirs.len());
    // in a repository of several projects, a container's only child is one of them too
    if layout.monorepo {
        for t in &containers {
            let (children, _) = group(t);
            if !children.is_empty() {
                split.entry(t).or_insert(children.len() + nested_in(t));
            }
        }
    }
    for (t, n) in &split {
        let (children, direct) = group(t);
        for c in children.keys() {
            let dir = format!("{t}/{c}");
            drafts.push(Draft {
                base: Some(dir.clone()),
                container: Some(t.to_string()),
                candidate: c.to_string(),
                patterns: cover(&dir, &roots, &files),
                why: vec![format!("a project in {t}/, a directory of projects ({n} here)")],
                ..Draft::default()
            });
        }
        if !direct.is_empty() {
            drafts.push(Draft {
                base: Some(t.to_string()),
                candidate: t.to_string(),
                patterns: direct,
                why: vec![format!("files directly in {t}/, beside the projects in it")],
                ..Draft::default()
            });
        }
    }

    // the rest of the root level: the root project's own code, or services of their own
    let root_ms: Vec<&Manifest> =
        by_dir.get("").map(|ms| ms.iter().copied().filter(|m| m.project).collect()).unwrap_or_default();
    let root_families: BTreeSet<&str> =
        root_ms.iter().filter_map(|m| manifest::family(base_name(&m.file))).collect();
    let mut root_patterns: Vec<String> = loose.iter().map(|f| f.to_string()).collect();
    let mut root_why: Vec<String> = Vec::new();
    for (t, srcs) in &tops {
        if split.contains_key(t) {
            continue;
        }
        let families: BTreeSet<&str> = srcs.iter().map(|(_, l)| l.family()).collect();
        let own = if OWN_DIRS.contains(t) {
            None
        } else if TEST_DIRS.contains(t) || TOOL_DIRS.contains(t) {
            Some(format!("{t}/ stays out of the root project: it runs on its own"))
        } else if root_ms.is_empty() {
            Some(format!("no manifest at the root claims {t}/"))
        } else if layout.monorepo {
            Some("a top-level directory in a repository of several projects".to_string())
        } else if !root_families.is_empty() && families.is_disjoint(&root_families) {
            let theirs: Vec<&str> = families.into_iter().collect();
            let ours: Vec<&str> = root_families.iter().copied().collect();
            Some(format!("its code is {}, the root project's is {}", theirs.join("/"), ours.join("/")))
        } else {
            None
        };
        match own {
            Some(why) => drafts.push(Draft {
                base: Some(t.to_string()),
                candidate: t.to_string(),
                patterns: cover(t, &roots, &files),
                why: vec![why],
                ..Draft::default()
            }),
            None => {
                root_patterns.extend(cover(t, &roots, &files));
                root_why.push(if OWN_DIRS.contains(t) {
                    format!("{t}/ is where a project keeps its own code")
                } else {
                    format!("{t}/ is in the root project's language, in a repository of one project")
                });
            }
        }
    }
    let root_lead = root_ms.iter().find(|m| m.identity.is_some()).or(root_ms.first());
    if !root_patterns.is_empty() {
        // a change to the root manifest is a change to the root project
        root_patterns.extend(root_ms.iter().map(|m| m.file.clone()));
        root_patterns.sort();
        root_patterns.dedup();
        let mut why = vec![match root_lead {
            Some(m) => match &m.identity {
                Some(id) => format!("{} at the root declares `{id}`", m.file),
                None => format!("{} at the root makes it a project", m.file),
            },
            None => "code at the root that no manifest claims".to_string(),
        }];
        if !loose.is_empty() {
            why.push(format!("{} source file(s) sit directly at the root", loose.len()));
        }
        why.extend(root_why);
        drafts.push(Draft {
            candidate: root_lead
                .and_then(|m| m.identity.as_deref())
                .map(short_name)
                .unwrap_or_else(|| "root".to_string()),
            patterns: root_patterns,
            manifest: root_lead.map(|m| m.file.clone()),
            identity: root_lead.and_then(|m| m.identity.clone()),
            why,
            ..Draft::default()
        });
    } else {
        for m in &root_ms {
            let id = m.identity.as_deref().map(|i| format!(" (`{i}`)")).unwrap_or_default();
            left_out.push(format!(
                "{}{id}: all of the code under the root belongs to the services above, so the root project is no service of its own",
                m.file
            ));
        }
    }

    let relatives = weigh(tree, &mut drafts);
    let names = settle_names(&mut drafts);
    let mut services: Vec<Unit> = drafts
        .into_iter()
        .zip(&names)
        .map(|(mut d, name)| {
            let (kind, why) = classify(&d);
            d.why.push(why);
            Unit {
                name: name.clone(),
                kind,
                patterns: d.patterns,
                languages: d.ev.languages,
                manifest: d.manifest,
                identity: d.identity,
                why: d.why,
            }
        })
        .collect();
    services.sort_by(|a, b| a.name.cmp(&b.name));
    let relatives = relatives
        .into_iter()
        .map(|(from, to, why)| Relative { from: names[from].clone(), to: names[to].clone(), why })
        .collect();
    let mut languages: BTreeMap<String, usize> = BTreeMap::new();
    for (_, lang) in &tree.sources {
        *languages.entry(lang.as_str().to_string()).or_default() += 1;
    }
    Plan { layout, languages, services, relatives, left_out }
}

fn layout(workspace: &[String], roots: usize, split: &BTreeMap<&str, usize>, deploy_dirs: usize) -> Layout {
    let mut reasons = workspace.to_vec();
    if roots >= 2 {
        reasons.push(format!("{roots} directories below the root have a manifest of their own"));
    }
    let strong = !reasons.is_empty();
    for (t, n) in split {
        reasons.push(format!("{t}/ holds {n} projects"));
    }
    if deploy_dirs >= 2 {
        reasons.push(format!("{deploy_dirs} directories have a Dockerfile or another deploy file"));
    }
    let confidence = match (strong, reasons.is_empty()) {
        (true, _) => "high",
        (false, false) => "medium",
        (false, true) => "low",
    };
    if reasons.is_empty() {
        reasons.push("no workspace file, nested manifest or directory of projects".to_string());
    }
    Layout { monorepo: confidence != "low", confidence, reasons }
}

// Tie the code, deploy files and compose builds to the drafts that hold them,
// and return the network dependencies compose shows, as draft indexes.
fn weigh(tree: &Tree, drafts: &mut [Draft]) -> Vec<(usize, usize, String)> {
    let by_base: BTreeMap<String, usize> =
        drafts.iter().enumerate().filter_map(|(i, d)| d.base.clone().map(|b| (b, i))).collect();
    let root = drafts.iter().position(|d| d.base.is_none());
    let patterns: Vec<Vec<String>> = drafts.iter().map(|d| d.patterns.clone()).collect();
    // the draft whose patterns hold `path`: the nearest base above it, else the root project
    let unit_of = |path: &str| -> Option<usize> {
        let mut d = dir_of(path);
        let i = loop {
            if let Some(i) = by_base.get(d) {
                break Some(*i);
            }
            if d.is_empty() {
                break root;
            }
            d = dir_of(d);
        }?;
        patterns[i].iter().any(|p| under(path, p)).then_some(i)
    };
    for (rel, lang) in &tree.sources {
        let Some(i) = unit_of(rel) else { continue };
        let ev = &mut drafts[i].ev;
        ev.sources += 1;
        if is_test_path(rel) {
            ev.tests += 1;
        }
        *ev.languages.entry(lang.as_str().to_string()).or_default() += 1;
        if runs_hint(rel) {
            ev.runs.push(format!("{rel} builds a program"));
        }
    }
    for d in &tree.deploys {
        if let Some(i) = unit_of(d) {
            drafts[i].ev.deploys.push(d.clone());
        }
    }
    for m in &tree.manifests {
        let Some(i) = unit_of(&m.file) else { continue };
        drafts[i].ev.serves.extend(m.serves.clone());
        drafts[i].ev.runs.extend(m.runs.clone());
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (file, services) in &tree.composes {
        let mut built: BTreeMap<&str, usize> = BTreeMap::new();
        for s in services {
            let Some(dir) = s.code_dir(dir_of(file)) else { continue };
            let probe = if dir.is_empty() { "_".to_string() } else { format!("{dir}/_") };
            let Some(i) = unit_of(&probe) else { continue };
            let from = if dir.is_empty() { "the root".to_string() } else { format!("{dir}/") };
            drafts[i].ev.builds.push(format!("{file} builds `{}` from {from}", s.name));
            built.insert(&s.name, i);
        }
        for s in services {
            let Some(&from) = built.get(s.name.as_str()) else { continue };
            for (target, why) in &s.needs {
                let Some(&to) = built.get(target.as_str()) else { continue };
                if from != to && seen.insert((from, to)) {
                    out.push((from, to, format!("{file}: {why}")));
                }
            }
        }
    }
    out
}

fn classify(d: &Draft) -> (Kind, String) {
    let base = d.base.as_deref().map(base_name).unwrap_or("");
    let top = d.base.as_deref().and_then(|b| b.split('/').next()).unwrap_or("");
    let container = d.container.as_deref().map(base_name).unwrap_or("");
    let ev = &d.ev;
    if TEST_DIRS.contains(&base) {
        return (Kind::Tests, format!("tests: {base}/ is named like a test suite"));
    }
    if ev.sources > 0 && ev.tests == ev.sources {
        return (Kind::Tests, "tests: every source file in it is a test".to_string());
    }
    if let Some(f) = ev.deploys.first() {
        return (Kind::Service, format!("service: {f} deploys it"));
    }
    if let Some(b) = ev.builds.first().or(ev.serves.first()) {
        return (Kind::Service, format!("service: {b}"));
    }
    if SERVICE_CONTAINERS.contains(&container) {
        return (Kind::Service, format!("service: it sits in {container}/, where deployables live"));
    }
    if TOOL_DIRS.contains(&container) || TOOL_DIRS.contains(&top) {
        let dir = if TOOL_DIRS.contains(&container) { container } else { top };
        return (Kind::Tool, format!("tool: it sits in {dir}/"));
    }
    if let Some(r) = ev.runs.first() {
        return (Kind::Tool, format!("tool: {r}, and nothing deploys it"));
    }
    (Kind::Library, "library: nothing deploys or runs it, so other code calls into it".to_string())
}

// One name per draft. A name two projects want goes to neither: each takes its path
// (`services/a/api` -> `services-a-api`), and the root project, which has no path, keeps the name.
fn settle_names(drafts: &mut [Draft]) -> Vec<String> {
    let mut wanted: BTreeMap<String, usize> = BTreeMap::new();
    for d in drafts.iter() {
        *wanted.entry(d.candidate.clone()).or_default() += 1;
    }
    let mut names = Vec::with_capacity(drafts.len());
    for d in drafts.iter_mut() {
        let mut name = d.candidate.clone();
        if name.is_empty() || name == "." {
            name = d.base.as_deref().map(base_name).unwrap_or("root").to_string();
        }
        if wanted.get(&d.candidate).copied().unwrap_or(0) > 1 {
            if let Some(b) = &d.base {
                d.why.push(format!("named by its path: another project also wants `{}`", d.candidate));
                name = b.replace('/', "-");
            }
        }
        names.push(name);
    }
    // two paths that still meet (`a-b/c`, `a/b-c`) are numbered
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for name in names.iter_mut() {
        let n = seen.entry(name.clone()).or_default();
        *n += 1;
        if *n > 1 {
            *name = format!("{name}-{n}");
        }
    }
    names
}
