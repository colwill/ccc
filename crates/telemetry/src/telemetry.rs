use crate::conventions::is_test_path;
use crate::languages::Language;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

mod diff;
mod instruments;
mod render;

pub use render::{markdown, text};

use diff::diff;
use instruments::collect_file;

pub const SCHEMA: &str = "ccc-telemetry/1";

// A file earns a parse by naming the API it would be instrumenting with. This
// is the whole cost control of the pass - and it is a correctness rule too,
// because `createCounter` is not a reserved word and a project is entitled to
// its own.
const MARKERS: &[&str] = &["opentelemetry", "System.Diagnostics.Metrics"];

// directory names whose contents describe somebody else's instrumentation
const VENDORED: &[&str] = &[
    "node_modules",
    "vendor",
    "third_party",
    "target",
    "dist",
    "build",
    ".git",
];

// a fluent chain is the statement, and a statement is not a whole function
const MAX_STATEMENT: usize = 600;
const STATEMENT_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Instrument {
    Counter,
    UpDownCounter,
    Histogram,
    Gauge,
    ObservableCounter,
    ObservableUpDownCounter,
    ObservableGauge,
}

impl Instrument {
    pub fn label(&self) -> &'static str {
        match self {
            Instrument::Counter => "counter",
            Instrument::UpDownCounter => "up-down-counter",
            Instrument::Histogram => "histogram",
            Instrument::Gauge => "gauge",
            Instrument::ObservableCounter => "observable-counter",
            Instrument::ObservableUpDownCounter => "observable-up-down-counter",
            Instrument::ObservableGauge => "observable-gauge",
        }
    }
}

// where an instrument is created
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Site {
    pub file: String,
    pub line: usize,
    pub function: String,
    pub language: String,
}

// one metric, as one side of the branch defines it
#[derive(Debug, Clone, Serialize)]
pub struct Metric {
    pub name: String,
    pub instrument: Instrument,
    // as the API spells it - `u64`, `Int64`, the C# generic argument - and
    // empty where the binding does not encode a type at all
    pub value_type: String,
    pub unit: String,
    pub description: String,
    // every place this name is created, lowest file and line first
    pub sites: Vec<Site>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetricChangeKind {
    Added,
    Removed,
    Renamed,
    InstrumentChanged,
    TypeChanged,
    UnitChanged,
    DescriptionChanged,
}

impl MetricChangeKind {
    pub fn label(&self) -> &'static str {
        match self {
            MetricChangeKind::Added => "added",
            MetricChangeKind::Removed => "removed",
            MetricChangeKind::Renamed => "renamed",
            MetricChangeKind::InstrumentChanged => "instrument-changed",
            MetricChangeKind::TypeChanged => "type-changed",
            MetricChangeKind::UnitChanged => "unit-changed",
            MetricChangeKind::DescriptionChanged => "description-changed",
        }
    }

    // the marker the text report draws it with
    fn marker(&self) -> char {
        match self {
            MetricChangeKind::Added => '+',
            MetricChangeKind::Removed => '-',
            _ => '~',
        }
    }

    // Whether a query written against the base still returns the same series. A new metric or a reworded
    // description breaks nothing; every other kind takes a name away or changes what its numbers mean.
    fn breaking(&self) -> bool {
        !matches!(
            self,
            MetricChangeKind::Added | MetricChangeKind::DescriptionChanged
        )
    }

    // report order: what a reader acts on first
    fn rank(&self) -> u8 {
        match self {
            MetricChangeKind::Removed => 0,
            MetricChangeKind::Renamed => 1,
            MetricChangeKind::InstrumentChanged => 2,
            MetricChangeKind::TypeChanged => 3,
            MetricChangeKind::UnitChanged => 4,
            MetricChangeKind::Added => 5,
            MetricChangeKind::DescriptionChanged => 6,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricChange {
    // The most severe property that moved. A metric can change its unit and its
    // description in one commit; `detail` carries every clause, and this names
    // the one worth reacting to.
    pub kind: MetricChangeKind,
    pub name: String,
    // the name at the base, set only on a rename
    #[serde(skip_serializing_if = "String::is_empty")]
    pub was: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Metric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Metric>,
    // one clause per property that moved, in the report's own words
    pub detail: Vec<String>,
    // a query written against the base does not survive this change
    pub breaking: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct TelemetryCounts {
    // metrics the head side defines, which is the surface being emitted now
    pub metrics: usize,
    pub added: usize,
    pub removed: usize,
    pub renamed: usize,
    // metrics that kept their name and changed a property
    pub modified: usize,
    pub breaking: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryReport {
    pub schema: &'static str,
    pub base_sha: String,
    pub head_sha: String,
    // neither side creates an instrument, so everything below is empty and the
    // project is simply not instrumented with OpenTelemetry
    pub instrumented: bool,
    pub changes: Vec<MetricChange>,
    // the whole head-side surface, not just what moved
    pub metrics: Vec<Metric>,
    // set when a side could not be read; the rest of the report is then empty
    // rather than wrong, because half a collection reads as deletions
    pub error: Option<String>,
    pub counts: TelemetryCounts,
}

impl TelemetryReport {
    fn empty(base_sha: &str, head_sha: &str, error: Option<String>) -> TelemetryReport {
        TelemetryReport {
            schema: SCHEMA,
            base_sha: base_sha.to_string(),
            head_sha: head_sha.to_string(),
            instrumented: false,
            changes: Vec::new(),
            metrics: Vec::new(),
            error,
            counts: TelemetryCounts::default(),
        }
    }

    // whether a gate should fail: a query written against the base broke, or a
    // side could not be read - "we could not look" is not "nothing moved"
    pub fn gates(&self) -> bool {
        self.counts.breaking > 0 || self.error.is_some()
    }
}

pub struct TelemetryOptions<'a> {
    pub base_sha: &'a str,
    pub head_sha: &'a str,
    // the head side is the working tree rather than the committed head
    pub worktree: bool,
}

pub fn analyse(root: &Path, opts: &TelemetryOptions) -> TelemetryReport {
    let prefix = git_prefix(root);
    let head_side = if opts.worktree {
        Side::Worktree
    } else {
        Side::Commit(opts.head_sha)
    };
    // each side is its own `git grep` over the whole tree, so both run at once
    let (base, head) = std::thread::scope(|s| {
        let head = s.spawn(|| collect(root, head_side, &prefix));
        let base = collect(root, Side::Commit(opts.base_sha), &prefix);
        (base, head.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
    });
    let base = match base {
        Ok(m) => m,
        Err(e) => return TelemetryReport::empty(opts.base_sha, opts.head_sha, Some(e)),
    };
    let head = match head {
        Ok(m) => m,
        Err(e) => return TelemetryReport::empty(opts.base_sha, opts.head_sha, Some(e)),
    };

    let changes = diff(&base, &head);
    let mut counts = TelemetryCounts {
        metrics: head.len(),
        ..TelemetryCounts::default()
    };
    for c in &changes {
        match c.kind {
            MetricChangeKind::Added => counts.added += 1,
            MetricChangeKind::Removed => counts.removed += 1,
            MetricChangeKind::Renamed => counts.renamed += 1,
            _ => counts.modified += 1,
        }
        if c.breaking {
            counts.breaking += 1;
        }
    }

    TelemetryReport {
        schema: SCHEMA,
        base_sha: opts.base_sha.to_string(),
        head_sha: opts.head_sha.to_string(),
        instrumented: !base.is_empty() || !head.is_empty(),
        changes,
        metrics: head.into_values().collect(),
        error: None,
        counts,
    }
}

// one side of the branch, and where it reads its source from
#[derive(Clone, Copy)]
enum Side<'a> {
    // the working tree, uncommitted edits and untracked files included
    Worktree,
    // a committed tree, read with `git show <sha>:<rel>`
    Commit(&'a str),
}

// Every metric one side defines, keyed by name. Both sides go through this same function - a difference
// in how the two are collected would show up as a change the branch never made.
fn collect(root: &Path, side: Side, prefix: &str) -> Result<BTreeMap<String, Metric>, String> {
    let mut args: Vec<&str> = vec!["grep", "-l", "-z", "-I", "-i", "--fixed-strings"];
    if matches!(side, Side::Worktree) {
        args.push("--untracked");
    }
    for m in MARKERS {
        args.push("-e");
        args.push(m);
    }
    if let Side::Commit(sha) = side {
        args.push(sha);
    }
    args.push("--");

    // searching a tree prints `<rev>:<path>`; searching the working tree prints
    // the path alone. Either way the path is relative to `root`, because git
    // resolves it against the directory it was run in
    let strip = match side {
        Side::Commit(sha) => format!("{sha}:"),
        Side::Worktree => String::new(),
    };
    let exclude = ccc_core::exclude::Exclude::load(root).map_err(|e| format!("{e:#}"))?;
    let mut candidates: Vec<String> = git_grep(root, &args)?
        .into_iter()
        .map(|line| line.strip_prefix(&strip).unwrap_or(&line).to_string())
        .filter(|rel| !rel.split('/').any(|seg| VENDORED.contains(&seg)))
        // a dotfile is tooling or local state, never the project's source
        .filter(|rel| !ccc_core::paths::is_dotfile(rel))
        // nor is what `.ccc/map.json` excludes, tracked by git or not
        .filter(|rel| !exclude.excludes(rel))
        // a metric defined by a test is a fixture, not something a dashboard reads
        .filter(|rel| !is_test_path(rel))
        .collect();
    candidates.sort();
    candidates.dedup();

    let mut out: BTreeMap<String, Metric> = BTreeMap::new();
    for rel in &candidates {
        let Some(lang) = Language::from_path(Path::new(rel)) else {
            continue;
        };
        let src = match side {
            Side::Worktree => std::fs::read_to_string(root.join(rel)).ok(),
            Side::Commit(sha) => crate::git::git_out(root, &["show", &format!("{sha}:{prefix}{rel}")]),
        };
        let Some(src) = src else {
            continue;
        };
        for m in collect_file(lang, rel, &src) {
            merge(&mut out, m);
        }
    }
    Ok(out)
}

// The same name created in two places is one metric with two definition sites, not two metrics.
// The facts come from the site that sorts first, so the two sides of a branch agree on which one spoke.
fn merge(out: &mut BTreeMap<String, Metric>, m: Metric) {
    match out.get_mut(&m.name) {
        Some(existing) => {
            existing.sites.extend(m.sites);
            existing.sites.sort();
            existing.sites.dedup();
        }
        None => {
            out.insert(m.name.clone(), m);
        }
    }
}

fn git_prefix(root: &Path) -> String {
    crate::git::git_out(root, &["rev-parse", "--show-prefix"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

// `git grep` says "nothing matched" with exit 1, which is not a failure
fn git_grep(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| format!("running git grep: {e}"))?;
    if !matches!(out.status.code(), Some(0) | Some(1)) {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "git grep failed".to_string()
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
mod tests;
