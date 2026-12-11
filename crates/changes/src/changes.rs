use crate::model::FileCache;
use crate::scan;
pub use crate::diff::changed_line_times;
use anyhow::Result;
use serde::Serialize;
use std::path::Path;

mod branch;
mod definitions;
mod detect;
mod edges;
mod init;
mod manifests;
mod minimal;
mod report;
mod resolve;
mod services;
mod story;

pub use branch::{deps_report, prepare, Prepared};
pub use detect::{detect, Kind, Layout, Plan, Relative, Unit};
pub use init::init_config;
pub use manifests::{cargo_deps, crate_deps, manifest_files, manifest_identities, manifest_identity, reach_through, ManifestFile};
pub use report::assemble;
pub use resolve::qualifier_names_service;
pub use services::{assign, build_matchers};
pub use story::{story, Stories};

// the service map is read from `.ccc/map.json`
pub use crate::config::{ChangesConfig, EncryptConfig, ReplaysConfig, CONFIG_NAME};

// 2: `tested` and `untested` follow the call graph's reach, and each changed function says how it is covered
// 3: only a test a runner can select covers anything - test code that names none is `unattributed`, a call
//    that may reach several definitions is `uncertain` - and neither is guessed into `direct`
pub const SCHEMA: &str = "ccc-changes/3";

// How a changed function is covered
#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Coverage {
    // a test calls it - itself or through a test helper - or a recorded run saw a fixture run it
    Direct,
    // a test calls something that calls it, `distance` calls up
    Reachable,
    // Test code reaches it but names no test a runner can select: a test file's top level, or a helper no
    // test is seen calling (a fixture its framework injects, a suite's method). Where is in `unattributed`.
    Unattributed,
    // the only tests that may reach it make a call that answers to it among other definitions - overloads,
    // `#[cfg]` variants - and nothing says which runs. They are in `maybe_tested_by`.
    Uncertain,
    // nothing within `MAX_HOPS` callers is called by a test
    Untested,
    // it is a test: the coverage, not something covered
    Test,
}


#[derive(Debug, Default)]
pub struct ChangesOptions {
    // base ref to diff against; None resolves to (origin/main)
    pub base: Option<String>,
    // extra `NAME=GLOB` service definitions merged over `.ccc/map.json`
    pub service_flags: Vec<(String, String)>,
    // Diff the base against the *working tree* rather than HEAD, so
    // uncommitted edits and untracked files count as changes. CI wants the
    // committed view (the default); an engineer wants this one.
    pub worktree: bool,
    // Off by default: it walks transcripts a CI run has no use for
    pub prompts: bool,
    // Work out what this branch did to the dependency tree. `ccc changes`
    // always asks for it
    pub deps: bool,
}


#[derive(Debug, Serialize, Clone)]
pub struct ChangedFile {
    pub path: String,
    // added | modified | deleted | renamed | copied | type_changed
    pub status: String,
    pub services: Vec<String>,
    // changed relative to HEAD as well as to the base: not committed yet
    pub uncommitted: bool,
    // the requests sent to claude/copilot that produced this file's changes,
    // strongest evidence first. Only populated with `prompts`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prompted_by: Vec<crate::prompts::PromptRef>,
}

#[derive(Debug, Serialize, Clone)]
pub struct ChangedFunction {
    // the definition in the map the report was built from: (file, function) indices. Never serialised - a
    // name and a line are how a reader addresses it - but what joins it back to the map, exactly.
    #[serde(skip)]
    pub def: (usize, usize),
    pub services: Vec<String>,
    pub file: String,
    pub function: String,
    pub lines: [usize; 2],
    // a test is known to reach it, or it is a test - `coverage` is `direct`, `reachable` or `test`
    pub tested: bool,
    pub coverage: Coverage,
    // calls between this function and the nearest one a test calls: 0 for `direct`, absent when nothing is
    // within reach and for a test
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<usize>,
    // `reachable` only: the callers at that distance that tests call, and those tests
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reached_via: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reached_by: Vec<TestedBySite>,
    // the tests that call this one, themselves or through a test helper, capped at MAX_TESTED_BY for
    // reading - `test_triggers` selects from all of them
    pub tested_by: Vec<String>,
    // the same tests, addressed rather than named: where each one is defined
    // and what tied it to this function. A name alone cannot be joined back to
    // a test without guessing, which is how a reader ends up looking at a
    // same-named test in another language.
    pub tested_by_sites: Vec<TestedBySite>,
    // `uncertain` only: the tests whose call may reach it, and may reach another definition instead
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub maybe_tested_by: Vec<TestedBySite>,
    // `unattributed` only: the test code that reaches it without naming a test - a file's top level, or the
    // helper no test is seen calling
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unattributed: Vec<crate::coverage::Unattributed>,
    pub called_from: Vec<String>,
    // the requests behind this function's changes: the same references the
    // file carries, narrowed to the ones whose evidence reaches this span
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prompted_by: Vec<crate::prompts::PromptRef>,
}

// a function the base held and the head no longer does
#[derive(Debug, Serialize, Clone)]
pub struct DeletedFunction {
    pub services: Vec<String>,
    // the file it was taken out of, as the base named it
    pub file: String,
    pub function: String,
    // the type it was a method of
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    // where it was in the base, decorators and attributes included
    pub lines: [usize; 2],
    // it was test code: what it covered may be left untested
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub test: bool,
}

// a type, or a constant no type or function holds, whose own lines changed. A method's body is the method's
// change, in `changed_functions`, not its class's.
#[derive(Debug, Serialize, Clone)]
pub struct ChangedDefinition {
    pub services: Vec<String>,
    pub file: String,
    pub name: String,
    // struct | enum | class | interface | trait | alias | union | protocol | const
    pub kind: String,
    // in the head, or in the base when `removed`
    pub lines: [usize; 2],
    // taken out: the head no longer defines it
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

// changed lines in no definition at all - imports, module-level statements and configuration - blank lines left out
#[derive(Debug, Serialize, Clone)]
pub struct ModuleCode {
    pub services: Vec<String>,
    pub file: String,
    // in the head, or in the base when `removed`
    pub lines: [usize; 2],
    // lines taken out with nothing put in their place, as the base numbered them
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

#[derive(Debug, Serialize, Clone)]
pub struct TestedBySite {
    pub test: String,
    pub file: String,
    pub line: usize,
    pub language: String,
    // observed | receiver-type | same-file | same-package | import | qualifier | rpc, weakest last - the
    // weakest link on the way, when the test reaches it through helpers
    pub evidence: String,
    // how many times a recorded run saw the test run this function - only on observed rows from a probe that counts
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls: Option<u64>,
    // the test helper whose call reaches it, when the test does not call it itself
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    // the test class the method is in, which a runner wants in its id
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

// The fewest tests that between them run every changed function a test is known to reach: each `direct` or
// `reachable` one. A changed test is not in the question - it is the coverage - and neither is a change only an
// uncertain call or test code naming no test reaches: nothing is known to run those.
#[derive(Debug, Serialize, Clone, Default)]
pub struct MinimalTests {
    // the test running the most changes first
    pub tests: Vec<MinimalTest>,
    // no quicker set runs them all - false where the search for one stopped early and a greedy set stands in
    pub exact: bool,
    // the changed functions they run between them
    pub functions: usize,
    // the changed functions that are not tests: what `functions` is a share of
    pub changed: usize,
    // the tests tied to at least one of those: what running every test the change triggers means
    pub candidates: usize,
    // what runs exactly these tests, one command per runner and project - `command` null, with a `reason`,
    // where no runner selects them by name
    pub commands: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize, Clone)]
pub struct MinimalTest {
    pub test: String,
    pub file: String,
    pub line: usize,
    pub language: String,
    // the test class it is in, which a runner wants in its id
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    // unit | contract | interop | integration | smoke | load - the order running one costs more in
    pub kind: &'static str,
    // what says so: `recorded` when a recorded run names the test, else `path`, read off where it lives
    pub kind_from: &'static str,
    // the longest a recorded run took to run it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    // the changed functions it runs, in report order
    pub runs: Vec<RanFunction>,
}

// a changed function, addressed as `changed_functions` addresses it
#[derive(Debug, Serialize, Clone)]
pub struct RanFunction {
    pub file: String,
    pub function: String,
    pub lines: [usize; 2],
}

#[derive(Debug, Serialize, Clone)]
pub struct EdgeSymbol {
    pub symbol: String,
    pub file: String,
    pub line: usize,
    // how the target was established: receiver-type | qualifier | project |
    // import | type-reference | name-only. Anything but `name-only` is
    // positive evidence; `name-only` is the untyped-language fallback.
    pub via: String,
    // call | type
    pub kind: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct ServiceEdge {
    pub from: String,
    pub to: String,
    // listed in `.ccc/map.json` `deps`
    pub declared: bool,
    // resolution found evidence for this edge too. Independent of `declared`:
    // declaring a dependency never skips the analysis, so an edge can be both,
    // and a declared edge with `detected: false` means the analysis ran and
    // found nothing - the expected shape for an HTTP/RPC/queue link.
    pub detected: bool,
    // detected call-site evidence, unique per symbol
    pub symbols: Vec<EdgeSymbol>,
}

#[derive(Debug, Serialize, Clone)]
pub struct Impact {
    pub service: String,
    pub reason: String,
    pub path: Vec<String>,
}

// a call that matched a definition somewhere but could not be attributed to
// one service with evidence; reported so exclusions are auditable
#[derive(Debug, Serialize, Clone)]
pub struct UnresolvedCall {
    pub symbol: String,
    pub file: String,
    pub line: usize,
    pub from: String,
    // ambiguous | no-evidence | unreachable (a crate the caller's is not built against, or a definition it
    // could not name) | dispatch (a call through an interface, whose implementations these services hold)
    pub reason: String,
    pub candidates: Vec<String>,
}

// a manifest below the root that no service's patterns cover
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct UncoveredProject {
    pub manifest: String,
    pub identity: String,
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct ChangesCounts {
    pub services_to_test: usize,
    pub changed_files: usize,
    pub changed_functions: usize,
    // changed functions a test reaches only through their callers
    pub reachable: usize,
    // changed functions test code reaches without naming a test, and those only a call that may reach
    // another definition does - neither is `untested`, and neither is known to be tested
    pub unattributed: usize,
    pub uncertain: usize,
    pub untested: usize,
    pub deleted_functions: usize,
    pub changed_definitions: usize,
    pub module_code: usize,
    pub unresolved_calls: usize,
    // calls from test code that leave the project (`std::fs::write`) and so
    // cover nothing here. Reported rather than dropped in silence: it is the
    // difference between "no test covers this" and "the analyser discarded the
    // evidence", and the two want different reactions.
    pub external_test_calls: usize,
    // test calls that stay inside the project but that nothing answers to with evidence - a bare name with
    // no import, a qualifier naming nothing the map holds. Not guessed at: counted, so the gap shows.
    pub unresolved_test_calls: usize,
    // changed functions a request accounts for
    pub prompted_functions: usize,
    pub unattributed_files: usize,
    // telemetric definitions this branch moved
    pub telemetry_changes: usize,
    pub telemetry_breaking: usize,
    // lines the branch adds that look like a credential
    pub secrets: usize,
}

#[derive(Debug, Serialize)]
pub struct ChangesReport {
    pub schema: &'static str,
    pub root: String,
    pub base: String,
    pub base_sha: String,
    pub head_sha: String,
    pub services: Vec<String>,
    pub changed_files: Vec<ChangedFile>,
    pub changed_functions: Vec<ChangedFunction>,
    // functions the branch took out
    pub deleted_functions: Vec<DeletedFunction>,
    // types and constants whose own lines the branch changed, or that it took out
    pub changed_definitions: Vec<ChangedDefinition>,
    // changed lines in no definition
    pub module_code: Vec<ModuleCode>,
    pub edges: Vec<ServiceEdge>,
    pub services_to_test: Vec<String>,
    pub impact: Vec<Impact>,
    pub untested: Vec<ChangedFunction>,
    // the fewest tests that between them run every changed function a test is known to reach
    pub minimal_tests: MinimalTests,
    pub unassigned_files: Vec<String>,
    // calls that matched a definition in another service but carried no
    // evidence naming it; surfaced so a missing edge can be explained
    pub unresolved_calls: Vec<UnresolvedCall>,
    // projects a manifest declares that no service covers - most often one
    // added after the map was written, whose changes now test nothing
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uncovered_projects: Vec<UncoveredProject>,
    // requests sent to an agent
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<crate::prompts::Turn>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unattributed: Vec<String>,
    // What this branch did to the dependency tree
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deps: Option<crate::deps::DepsReport>,
    // what this branch did to the OpenTelemetry metrics
    pub telemetry: crate::telemetry::TelemetryReport,
    // what this branch adds that looks like a credential - said before it is pushed
    pub secrets: crate::secrets::Report,
    pub counts: ChangesCounts,
}

// Analyze `root` and build the changes report, parsing the tree first.
pub fn changes(root: &Path, root_label: &str, opts: &ChangesOptions) -> Result<ChangesReport> {
    let files = scan::collect_files(root)?;
    // the git half needs nothing from the map, so it runs while the map is parsed
    let (caches, prepared) = std::thread::scope(|s| {
        let prepared = s.spawn(|| prepare(root, opts));
        let caches = scan::build_caches(root, &files);
        (caches, prepared.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
    });
    let report = assemble(root, root_label, opts, &caches, prepared?, None);
    // a large map takes a while to free, and the caller only wants the report
    std::thread::spawn(move || drop(caches));
    report
}

// Same analysis against an already-parsed map, so a caller that holds one
// (`ccc run`) does not pay to walk and re-parse the tree.
pub fn changes_with_caches(
    root: &Path,
    root_label: &str,
    opts: &ChangesOptions,
    caches: &[FileCache],
) -> Result<ChangesReport> {
    assemble(root, root_label, opts, caches, prepare(root, opts)?, None)
}

#[cfg(test)]
mod tests;
