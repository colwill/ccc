use super::services::build_matchers;
use super::ChangesOptions;
use crate::config::ChangesConfig;
use super::definitions::{read_base, BaseFile};
use crate::diff::{parse_hunks, parse_name_status, parse_removals, write_times};
use crate::exclude::Exclude;
use crate::git::{git, git_bytes, resolve_base};
use anyhow::{bail, Result};
use globset::GlobSet;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// What a change report needs from git and the disk and nothing from the parsed
// map - the diff and what it did to dependencies, metrics, secrets and which
// request made it - so a caller can have it read while the map is parsed.
pub struct Prepared {
    pub(super) config: ChangesConfig,
    pub(super) matchers: Vec<(String, GlobSet)>,
    pub(super) service_names: Vec<String>,
    pub(super) base_label: String,
    pub(super) base_sha: String,
    pub(super) head_sha: String,
    pub(super) statuses: Vec<(String, String)>,
    pub(super) hunks: BTreeMap<String, Vec<(usize, usize)>>,
    // the base side of every source file the diff took lines out of
    pub(super) removed: Vec<BaseFile>,
    pub(super) uncommitted: BTreeSet<String>,
    pub(super) deps: Option<crate::deps::DepsReport>,
    pub(super) telemetry: crate::telemetry::TelemetryReport,
    pub(super) secrets: crate::secrets::Report,
    pub(super) turns: Vec<crate::prompts::Turn>,
    pub(super) attribution: crate::prompts::Attribution,
}

pub fn prepare(root: &Path, opts: &ChangesOptions) -> Result<Prepared> {
    let mut config = ChangesConfig::load(root)?;
    for (name, glob) in &opts.service_flags {
        config
            .services
            .entry(name.clone())
            .or_default()
            .push(glob.clone());
    }
    let implicit = config.services.is_empty();
    if implicit {
        // no config: the whole root is one service "." no cross-service edges
        config.services.insert(".".into(), vec!["**".into()]);
    }
    // `relatives` may only name services this map declares
    for (from, tos) in &config.relatives {
        for t in std::iter::once(from).chain(tos) {
            if config.services.contains_key(t) {
                continue;
            }
            let known: Vec<String> = config.services.keys().cloned().collect();
            bail!(
                "map.json relatives mention unknown service '{t}' \
                 (known: {})",
                known.join(", ")
            );
        }
    }
    let matchers = build_matchers(&config.services)?;
    let service_names: Vec<String> = config.services.keys().cloned().collect();
    let (base_label, base_sha) = resolve_base(root, opts.base.as_deref())?;
    let head_sha = git(root, &["rev-parse", "HEAD"])?.trim().to_string();
    // With `worktree`, omitting the second ref makes git diff the base against
    // the working tree, so staged and unstaged edits are included.
    let mut diff_refs: Vec<&str> = vec![&base_sha];
    if !opts.worktree {
        diff_refs.push("HEAD");
    }
    let mut name_status_args = vec!["diff", "--relative", "--name-status", "-z", "-M"];
    name_status_args.extend(&diff_refs);
    let statuses = parse_name_status(&git_bytes(root, &name_status_args)?);
    // the patch as ccc asks for it, whatever the repository's diff config says - see `diff::PATCH_ARGS`
    let hunk_diff = crate::diff::hunk_diff(root, &diff_refs)?;
    let mut hunks = parse_hunks(&hunk_diff);
    // the same diff read from the base side: what each file lost, to be read against what it held
    let removals = parse_removals(&hunk_diff);
    drop(hunk_diff);

    // Files not yet known to git are changes too - a brand new source file is
    // the most likely thing to need a test. `git diff` cannot see them.
    let mut statuses = statuses;
    let mut untracked: BTreeSet<String> = BTreeSet::new();
    if opts.worktree {
        for path in crate::diff::untracked(root)? {
            // the whole file is new, so every function in it is changed
            hunks.entry(path.clone()).or_insert_with(|| vec![(1, usize::MAX)]);
            statuses.push(("added".to_string(), path.clone()));
            untracked.insert(path);
        }
    }
    // which of those changes are not committed yet
    let uncommitted: BTreeSet<String> = if opts.worktree {
        let mut set = untracked.clone();
        for (_, p) in parse_name_status(&git_bytes(
            root,
            &["diff", "--relative", "--name-status", "-z", "-M", "HEAD"],
        )?) {
            set.insert(p);
        }
        set
    } else {
        BTreeSet::new()
    };
    // What `.ccc/map.json` excludes is no change this report counts, tracked by git or not. The dependency
    // check still reads every path the branch touched: a lockfile is one wherever it sits.
    let touched = statuses.clone();
    let exclude = Exclude::new(&config.exclude)?;
    let mut removals = removals;
    if !exclude.is_empty() {
        statuses.retain(|(_, p)| !exclude.excludes(p));
        hunks.retain(|p, _| !exclude.excludes(p));
        removals.retain(|r| !exclude.excludes(r.new.as_deref().unwrap_or(&r.old)));
    }
    let uncommitted: BTreeSet<String> = uncommitted.into_iter().filter(|p| !exclude.excludes(p)).collect();

    // These five share nothing and each waits on git or the disk, so they run
    // side by side: the slowest sets the pace rather than their sum.
    let (deps, telemetry, secrets, (turns, attribution), removed) = std::thread::scope(|s| {
        // what each file held before the diff took lines out of it
        let removed = s.spawn(|| read_base(root, &base_sha, &removals));
        // what the branch did to the dependency tree
        let deps = s.spawn(|| {
            opts.deps.then(|| {
                crate::deps::analyse(
                    root,
                    &crate::deps::DepsOptions {
                        base_sha: &base_sha,
                        head_sha: &head_sha,
                        worktree: opts.worktree,
                        touched: &touched,
                        offline: false,
                    },
                )
            })
        });
        // what the branch did to the metrics the source emits
        let telemetry = s.spawn(|| {
            crate::telemetry::analyse(
                root,
                &crate::telemetry::TelemetryOptions {
                    base_sha: &base_sha,
                    head_sha: &head_sha,
                    worktree: opts.worktree,
                },
            )
        });
        // what the branch adds that looks like a credential, while it can still be taken out
        let secrets = s.spawn(|| crate::secrets::against(root, &base_label, &base_sha, opts.worktree));
        // which request produced which change
        let prompts = if opts.prompts {
            let (mut turns, _) = crate::prompts::collect(root, &crate::prompts::PromptsOptions::default());
            let times = write_times(root, &base_sha, &hunks, &uncommitted);
            let attribution = crate::prompts::attribute(root, &turns, &hunks, &times);
            // A report names no dotfile and nothing map.json excludes, so neither does the list of what each
            // request wrote. References go by turn id, and a turn left with no
            // edits still stands: a question that changed nothing is an answer.
            for turn in &mut turns {
                turn.edits.retain(|e| !crate::paths::is_dotfile(&e.path) && !exclude.excludes(&e.path));
            }
            (turns, attribution)
        } else {
            (Vec::new(), crate::prompts::Attribution::default())
        };
        (
            deps.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            telemetry.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            secrets.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            prompts,
            removed.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
        )
    });

    Ok(Prepared {
        config,
        matchers,
        service_names,
        base_label,
        base_sha,
        head_sha,
        statuses,
        hunks,
        removed,
        uncommitted,
        deps,
        telemetry,
        secrets,
        turns,
        attribution,
    })
}

// The dependency delta on its own
pub fn deps_report(
    root: &Path,
    base: Option<&str>,
    worktree: bool,
) -> Result<(String, crate::deps::DepsReport)> {
    let (base_label, base_sha) = resolve_base(root, base)?;
    let head_sha = git(root, &["rev-parse", "HEAD"])?.trim().to_string();
    let mut diff_refs: Vec<&str> = vec![&base_sha];
    if !worktree {
        diff_refs.push("HEAD");
    }
    let mut args = vec!["diff", "--relative", "--name-status", "-z", "-M"];
    args.extend(&diff_refs);
    let mut touched = parse_name_status(&git_bytes(root, &args)?);
    // a lockfile git has never seen is still a lockfile this branch added
    if worktree {
        for path in crate::diff::untracked(root)? {
            touched.push(("added".to_string(), path));
        }
    }
    let report = crate::deps::analyse(
        root,
        &crate::deps::DepsOptions {
            base_sha: &base_sha,
            head_sha: &head_sha,
            worktree,
            touched: &touched,
            offline: false,
        },
    );
    Ok((base_label, report))
}
