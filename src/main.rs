use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use codecache::{Encoding, ChangesOptions, ChangesReport};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod plugins;

#[derive(Parser)]
#[command(
    name = "ccc",
    about = "The Static Analyser for CICD and Agents",
    version,
    after_help = ccc_plugin::catalog::help()
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    // read every `ccc:skip` as an ordinary comment, so the code it marks is
    // mapped, searched, measured and edited like the rest - any command
    #[arg(long, global = true)]
    ignore_skip: bool,
    // parse every file afresh rather than reading back an earlier run's parse - `CCC_CACHE_DIR` moves them
    #[arg(long, global = true)]
    no_parse_cache: bool,
    // read `ccc-observed/1` records from here too - a file, a directory or a url, repeatable
    #[arg(long, global = true, value_name = "SRC")]
    observed: Vec<String>,
}

const CACHE_DIR: &str = ".ccc";

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OutputFormat {
    // Human-readable summary (default).
    Text,
    // Machine-readable JSON.
    Json,
}

#[derive(Subcommand)]
enum Command {
    // parse a project and report what the map holds. Writes nothing without
    // `--dir`: the map is what every other command reads, and it is built in
    // memory whether or not a copy is left on disk
    Scan {
        #[arg(default_value = ".")]
        path: PathBuf,
        // Also write the markdown cache. Bare `--dir` writes `<PATH>/.ccc`;
        // `--dir=DIR` writes there instead, relative to `PATH`. The value needs
        // `=` so a bare `--dir` cannot swallow the path argument after it.
        #[arg(long, value_name = "DIR", num_args = 0..=1, require_equals = true,
              default_missing_value = CACHE_DIR)]
        dir: Option<PathBuf>,
        // pre-encode the written markdown into a token stream. Needs `--dir`:
        // the stream is an encoding of those files, so they have to exist
        #[arg(long, requires = "dir")]
        tokens: bool,
        #[arg(long, default_value = "o200k_base")]
        encoding: String,
    },
    Tokenize {
        #[arg(default_value = ".")]
        path: PathBuf,
        // the cache to encode, relative to `PATH` (default `.ccc`)
        #[arg(long, value_name = "DIR", default_value = CACHE_DIR)]
        dir: PathBuf,
        #[arg(long, default_value = "o200k_base")]
        encoding: String,
    },
    // Set `.ccc/` up: a service map worked out from the tree - one service per
    // project its manifests declare, split along `services/`-style directories.
    // A person checks it afterwards; an existing one is kept.
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        // print every decision and the map it adds up to, and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    // surface branch changes to a continuous-testing suite: which services
    // changed, who calls them, and what needs testing (JSON by default)
    Changes {
        #[arg(default_value = ".")]
        path: PathBuf,
        // base ref to diff against (default: merge-base with origin/main,
        // main, origin/master or master - first that exists)
        #[arg(long)]
        base: Option<String>,
        // define/extend a service inline: NAME=GLOB (repeatable; merged over
        // `.ccc/map.json`)
        #[arg(long = "service", value_name = "NAME=GLOB")]
        services: Vec<String>,
        // output format (default json - changes is built for pipelines)
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
        // exit non-zero when changed functions have no detected test reference
        #[arg(long)]
        fail_untested: bool,
        // include uncommitted edits and untracked files in the diff. CI wants
        // the committed view (the default); a local run usually wants this
        #[arg(long)]
        worktree: bool,
        // name the request behind each change
        #[arg(long)]
        prompts: bool,
        // narrow the output to what this branch did to the OpenTelemetry
        #[arg(long)]
        telemetry: bool,
        // render one section as markdown for an agent
        #[arg(long)]
        markdown: bool,
        // exit non-zero when the change introduces an advisory
        #[arg(long)]
        fail_introduced: bool,
        // also write a single-file HTML view of the report, e.g. ccc-changes-rust.html
        #[arg(long, value_name = "FILE")]
        html: Option<PathBuf>,
        // render --html from an existing changes JSON report instead of running
        // the analysis (no git needed)
        #[arg(long, value_name = "REPORT.json", requires = "html")]
        from: Option<PathBuf>,
        // with --html: write the branch as stories - what each request asked of an agent, why it made each change,
        // and what to check before merging - instead of the full report. Reads agent transcripts, as --prompts does
        #[arg(long, requires = "html", conflicts_with = "from")]
        session: bool,
        // print only the optimal tests to run - the quickest set that runs every change a test is known to
        // reach - and the commands that run exactly them
        #[arg(long, conflicts_with_all = ["telemetry", "markdown"])]
        optimal: bool,
    },
    // what this branch did to the dependency tree
    Deps {
        #[arg(default_value = ".")]
        path: PathBuf,
        // base ref to diff against
        #[arg(long)]
        base: Option<String>,
        // include uncommitted edits and untracked files in the diff
        #[arg(long)]
        worktree: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
        // render the dependency delta as markdown for an agent
        #[arg(long)]
        markdown: bool,
        // exit non-zero when the change introduces an advisory
        #[arg(long)]
        fail_introduced: bool,
    },
    Prompts {
        #[arg(default_value = ".")]
        path: PathBuf,
        // base ref to diff against
        #[arg(long)]
        base: Option<String>,
        #[arg(long, value_name = "NAME")]
        agent: Option<String>,
        // restrict to exactly one session id: the caller's own, self-reported
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        // self-reported model name; only takes effect paired with --session
        #[arg(long, value_name = "NAME")]
        model: Option<String>,
        #[arg(long, value_name = "DAYS")]
        since: Option<u64>,
        #[arg(long)]
        worktree: bool,
        #[arg(long)]
        record: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    // analyse the project and emit the insights payload
    Insights {
        #[arg(default_value = ".")]
        path: PathBuf,
        // base ref for the test-trigger diff
        #[arg(long)]
        base: Option<String>,
    },
    // scan this project's own source for security findings
    Sast {
        #[arg(default_value = ".")]
        path: PathBuf,
        // include test files, which normally carry fixtures rather than leaks
        #[arg(long)]
        include_tests: bool,
        // only report findings at or above this severity
        #[arg(long, default_value = "low")]
        min_severity: String,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    // resolve dependencies from lockfiles and check them against the OSV advisory database
    Audit {
        #[arg(default_value = ".")]
        path: PathBuf,
        // resolve only; never reach for the advisory database
        #[arg(long)]
        offline: bool,
        // let a dev/build-only advisory fail the run too
        #[arg(long)]
        dev: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    // a copy of the project with ccc's runtime probes in - every function counts its runs, every test names itself a
    // fixture and every server and client carries that fixture, so one recorded run says which tests ran which code
    Probe {
        // go, rust, cpp (c++), typescript (ts) or python (py) - several, comma-separated, probe into one copy
        #[arg(value_name = "LANG")]
        langs: String,
        #[arg(default_value = ".")]
        path: PathBuf,
        // where the instrumented copy goes - the project itself is never touched
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
        // GLOB=KIND - the fixture kind of the tests a glob matches, over what their path says (unit, contract,
        // interop, integration, smoke, load) - repeatable
        #[arg(long = "kind", value_name = "GLOB=KIND")]
        kinds: Vec<String>,
        // write into an --out that already holds files
        #[arg(long)]
        force: bool,
        // the directory records name files from - the nearest ccc project or repository above PATH by default
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    // add plugins from a ccc release - `ccc add replay`. From the release this ccc came from, so
    // each speaks its protocol; every file is checked against the release's sha256 before it runs
    Add {
        #[arg(value_name = "PLUGIN", required = true)]
        plugins: Vec<String>,
        // the release to add from instead: a tag (`v2.1.0`) or `latest`. `CCC_PLUGINS_URL` names a mirror
        #[arg(long, value_name = "TAG")]
        release: Option<String>,
        // fetch it again though this version is already added
        #[arg(long)]
        force: bool,
    },
    // take plugins `ccc add` added off this machine
    Remove {
        #[arg(value_name = "PLUGIN", required = true)]
        plugins: Vec<String>,
    },
    // the plugins found here, and what the rest would add
    Plugins {
        // also what the release carries, and whether each here is its version
        #[arg(long)]
        available: bool,
        // the release --available reads: a tag (`v2.1.0`) or `latest`
        #[arg(long, value_name = "TAG", requires = "available")]
        release: Option<String>,
        #[arg(long)]
        json: bool,
    },
    // a command a plugin adds - `ccc run`, `ccc replay` - run by that plugin
    #[command(external_subcommand)]
    External(Vec<OsString>),
    // install this `ccc` binary onto your PATH (Linux; defaults to ~/.local/bin)
    Install {
        // Directory to install into, positionally: `ccc install ~/bin`. Every
        // other command takes its path this way, and naming a destination is
        // the only argument this one has.
        #[arg(value_name = "DIR")]
        path: Option<PathBuf>,
        // the same directory as a flag, for anyone already spelling it out
        #[arg(long, value_name = "DIR", conflicts_with = "path")]
        dir: Option<PathBuf>,
        // overwrite an existing `ccc` in the target directory
        #[arg(long)]
        force: bool,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ccc: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

// ccc:skip
fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    // before anything is parsed, so every map this process builds agrees
    codecache::extract::ignore_skips(cli.ignore_skip);
    if !cli.no_parse_cache {
        codecache::parse_cache::enable();
    }
    codecache::observed::add_sources(cli.observed.clone());
    match cli.command {
        Command::Scan {
            path,
            dir,
            tokens,
            encoding,
        } => {
            let root = canonical(&path);
            // a relative `--dir` is relative to what was scanned, so the same
            // flag means the same place whatever directory it was run from
            let out = dir.map(|d| root.join(d));
            let report = codecache::scan(&root, out.as_deref())?;
            let t = report.totals;
            let mapped = format!(
                "{} files: {} funcs, {} consts, {} refs, {} notes",
                report.files, t.funcs, t.consts, t.refs, t.notes
            );
            match &report.out_dir {
                Some(d) => println!("Mapped {mapped}\nWrote {}", d.display()),
                // nothing was written, and saying so is the difference between
                // "it worked" and "where did my files go"
                None => println!("Mapped {mapped} (in memory; --dir writes the markdown)"),
            }
            // source the map does not hold is said out loud, so a missing file is never a silent gap
            for s in &report.skipped {
                println!("skipped: {} ({})", s.path, s.reason);
            }
            if tokens {
                let d = out.as_deref().expect("clap enforces --tokens requires --dir");
                // exactly what was written above, not a re-read of it
                run_tokenize(&report.rendered, d, &encoding)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Init { path, dry_run } => {
            let root = canonical(&path);
            // the service map is the file a person is meant to edit, and an
            // existing one is their work, not something to overwrite
            let existing = codecache::changes::ChangesConfig::path(&root);
            if dry_run {
                print!("{}", codecache::changes::detect(&root)?.text());
                match existing {
                    Some(e) => println!("\n{} exists and is kept: `ccc init` never replaces it", e.display()),
                    None => println!("\nnothing written: `ccc init` writes the map above"),
                }
                return Ok(ExitCode::SUCCESS);
            }
            match existing {
                Some(existing) => println!(
                    "kept {} - `ccc init --dry-run` shows the map detection would write",
                    existing.display()
                ),
                None => {
                    let (cfg, plan) = codecache::init_config(&root)?;
                    print!("{}", plan.summary());
                    println!(
                        "Wrote {} - check it with `ccc changes --base main --format text`; \
                         `ccc init --dry-run` explains each service",
                        cfg.display()
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Tokenize { path, dir, encoding } => {
            let root = canonical(&path);
            // the map, built here and now - not read back off a `.ccc` that may
            // not exist and may not match the source if it does
            let files = codecache::scan::collect_files(&root)?;
            let caches = codecache::scan::build_caches(&root, &files);
            let corpus =
                codecache::scan::render_all(&root, &caches, &codecache::render::now_ts());
            run_tokenize(&corpus, &root.join(dir), &encoding)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Changes {
            path,
            base,
            services,
            format,
            fail_untested,
            worktree,
            prompts,
            telemetry,
            markdown,
            fail_introduced,
            html,
            from,
            session,
            optimal,
        } => {
            let root = canonical(&path);

            // render the HTML view from a saved report, no analysis
            if let Some(from) = from {
                let html_path = html.expect("clap enforces --from requires --html");
                let raw = std::fs::read_to_string(&from)
                    .with_context(|| format!("reading {}", from.display()))?;
                let report: serde_json::Value = serde_json::from_str(&raw)
                    .with_context(|| format!("parsing {} as a changes report", from.display()))?;
                codecache::html::write_changes_html(&html_path, &report, &html_title(&html_path))?;
                println!("Wrote {}", html_path.display());
                return Ok(ExitCode::SUCCESS);
            }
            let service_flags = services
                .iter()
                .map(|s| {
                    s.split_once('=')
                        .map(|(n, g)| (n.trim().to_string(), g.trim().to_string()))
                        .filter(|(n, g)| !n.is_empty() && !g.is_empty())
                        .ok_or_else(|| anyhow!("--service wants NAME=GLOB, got '{s}'"))
                })
                .collect::<Result<Vec<_>>>()?;
            let opts = ChangesOptions {
                worktree,
                base,
                service_flags,
                // a story is told from the requests behind the change, so it reads the transcripts that name them
                prompts: prompts || session,
                deps: true,
            };
            let report = codecache::changes(&root, &path_str(&path), &opts)?;
            if let Some(html_path) = &html {
                if session {
                    // the stories read the lines from git itself, against the same base the report used
                    let stories = codecache::changes::story(&root, &report, worktree)?;
                    let value = serde_json::to_value(&stories)?;
                    codecache::html::write_story_html(html_path, &value, &html_title(html_path))?;
                } else {
                    let value = serde_json::to_value(&report)?;
                    codecache::html::write_changes_html(html_path, &value, &html_title(html_path))?;
                }
                // stderr so stdout stays pure JSON for pipelines
                eprintln!("wrote {}", html_path.display());
            }

            match (telemetry, markdown, format) {
                // only the optimal tests to run, and what runs them
                _ if optimal => print_optimal(&report.minimal_tests, format)?,
                (true, true, _) => {
                    print!(
                        "{}",
                        codecache::telemetry::markdown(&report.telemetry, &report.base)
                    )
                }
                (true, false, OutputFormat::Json) => {
                    println!("{}", serde_json::to_string(&report.telemetry)?)
                }
                (true, false, OutputFormat::Text) => print!(
                    "{}",
                    codecache::telemetry::text(&report.telemetry, &report.base)
                ),
                (false, true, _) => {
                    let d = report.deps.as_ref().expect("`changes` always computes the delta");
                    print!("{}", codecache::deps::markdown(d, &report.base));
                }
                (false, false, OutputFormat::Json) => {
                    println!("{}", serde_json::to_string(&report)?)
                }
                (false, false, OutputFormat::Text) => print_changes_text(&report),
            }
            if fail_untested && !report.untested.is_empty() {
                eprintln!(
                    "changes: {} changed function(s) no test reaches, directly or through their callers",
                    report.untested.len()
                );
                return Ok(ExitCode::FAILURE);
            }
            if fail_introduced {
                let d = report.deps.as_ref().expect("`changes` always computes the delta");
                if gate_introduced("changes", d) {
                    return Ok(ExitCode::FAILURE);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Deps {
            path,
            base,
            worktree,
            format,
            markdown,
            fail_introduced,
        } => {
            let root = canonical(&path);
            let (base_label, report) =
                codecache::changes::deps_report(&root, base.as_deref(), worktree)?;
            match (markdown, format) {
                (true, _) => print!("{}", codecache::deps::markdown(&report, &base_label)),
                (false, OutputFormat::Json) => println!("{}", serde_json::to_string(&report)?),
                (false, OutputFormat::Text) => {
                    print!("{}", codecache::deps::text(&report, &base_label))
                }
            }
            if fail_introduced && gate_introduced("deps", &report) {
                return Ok(ExitCode::FAILURE);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Prompts {
            path,
            base,
            agent,
            session,
            model,
            since,
            worktree,
            record,
            format,
        } => {
            let root = canonical(&path);
            let opts = codecache::PromptsOptions {
                base,
                worktree,
                agent,
                since_days: since,
                record,
                session,
                model,
            };
            opts.check()?;
            let report = codecache::prompts(&root, &path_str(&path), &opts)?;
            match format {
                OutputFormat::Json => println!("{}", serde_json::to_string(&report)?),
                OutputFormat::Text => print_prompts_text(&report),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Insights { path, base } => {
            let root = canonical(&path);
            let label = root
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(".")
                .to_string();
            let report = codecache::insights::analyse(&root, &label, base.as_deref())?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Sast { path, include_tests, min_severity, format } => {
            let root = canonical(&path);
            let report = codecache::sast::analyse(&root, include_tests);
            let floor = match min_severity.to_ascii_lowercase().as_str() {
                "high" => codecache::sast::Severity::High,
                "medium" | "moderate" => codecache::sast::Severity::Medium,
                _ => codecache::sast::Severity::Low,
            };
            let shown: Vec<&codecache::sast::Finding> =
                report.findings.iter().filter(|f| f.severity <= floor).collect();
            match format {
                OutputFormat::Text => print_sast_text(&report, &shown),
                OutputFormat::Json => println!("{}", serde_json::to_string(&report)?),
            }
            // only a high finding fails the run, so CI does not break on a checksum
            let high = shown
                .iter()
                .filter(|f| f.severity == codecache::sast::Severity::High)
                .count();
            Ok(if high > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }
        Command::Audit { path, offline, dev, format } => {
            let root = canonical(&path);
            let mut report = codecache::audit::resolve(&root);
            if !offline {
                codecache::audit::assess(&mut report);
            }
            codecache::audit::locate(&root, &mut report);
            match format {
                OutputFormat::Text => print_audit_text(&report, offline),
                OutputFormat::Json => println!("{}", serde_json::to_string(&report)?),
            }
            // a runtime advisory fails the run so CI can gate on it; dev ones only with --dev
            let gating = if dev {
                report.findings.len()
            } else {
                report.runtime_findings().len()
            };
            Ok(if gating > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }
        Command::Probe { langs, path, out, kinds, force, root, format } => {
            let targets = langs.split(',').map(|l| parse_target(l.trim())).collect::<std::result::Result<Vec<_>, _>>().map_err(|e| anyhow!(e))?;
            let opts = codecache::probe::Options { targets, src: path, out, kinds, force, root };
            let report = codecache::probe::probe(&opts)?;
            match format {
                OutputFormat::Text => print!("{}", report.describe()),
                OutputFormat::Json => println!("{}", serde_json::to_string(&report)?),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Add { plugins, release, force } => plugins::add(&plugins, release.as_deref(), force),
        Command::Remove { plugins } => plugins::remove(&plugins),
        Command::Plugins { available, release, json } => plugins::list(available, release.as_deref(), json),
        Command::External(args) => {
            let globals = ccc_plugin::Globals { ignore_skip: cli.ignore_skip, no_parse_cache: cli.no_parse_cache, observed: cli.observed };
            plugins::dispatch(&globals.args(), &args)
        }
        Command::Install { path, dir, force } => run_install(path.or(dir), force),
    }
}

fn parse_target(s: &str) -> std::result::Result<codecache::probe::Target, String> {
    codecache::probe::Target::parse(s).ok_or_else(|| format!("'{s}' is not a language ccc probes - go, rust, cpp, typescript or python"))
}

// `--fail-introduced` shared by `changes` and `deps` when the
// run should fail, with the reason already on stderr
fn gate_introduced(cmd: &str, d: &codecache::deps::DepsReport) -> bool {
    if !d.gates() {
        return false;
    }
    match d.error.as_deref() {
        // "we could not check" is not "it is fine"
        Some(err) => eprintln!("{cmd}: the dependency delta was not assessed - {err}"),
        None => {
            eprintln!("{cmd}: this branch introduces advisories the base did not carry:");
            for f in &d.introduced {
                eprintln!(
                    "  {} {} - {} {}",
                    f.advisory.id, f.advisory.severity, f.package.name, f.package.version
                );
            }
        }
    }
    true
}

fn print_sast_text(r: &codecache::sast::SastReport, shown: &[&codecache::sast::Finding]) {
    use codecache::sast::Severity;
    println!(
        "security: {} finding(s) across {} file(s) - {} rule(s) applied",
        shown.len(),
        r.files_scanned,
        r.rules.len()
    );
    println!(
        "  high {}, medium {}, low {}",
        r.by_severity(Severity::High),
        r.by_severity(Severity::Medium),
        r.by_severity(Severity::Low)
    );
    if shown.is_empty() {
        println!("\nnothing matched - these are syntax-level rules, not a proof of safety");
        return;
    }
    for f in shown {
        println!(
            "\n  [{}] {} {}:{} in {}",
            f.severity.as_str(),
            f.rule,
            f.file,
            f.line,
            f.function
        );
        println!("        {}", f.message);
        println!("        evidence: {}", f.evidence);
        println!("        {} - {}", f.cwe, f.hint);
    }
    println!("\nevery finding is a syntax match with no data flow behind it - confirm in the source");
}

fn print_audit_text(r: &codecache::audit::AuditReport, offline: bool) {
    println!(
        "dependencies: {} resolved from {} lockfile(s), {} direct",
        r.packages.len(),
        r.lockfiles.len(),
        r.direct_count()
    );
    for lock in &r.lockfiles {
        let n = r.packages.iter().filter(|p| &p.lockfile == lock).count();
        println!("  {lock} - {n} package(s)");
    }
    if !r.unresolved.is_empty() {
        // a coverage gap is not a clean result, so it is never left implicit
        println!("\nnot resolved ({}):", r.unresolved.len());
        for u in &r.unresolved {
            println!("  {} - {}", u.manifest, u.reason);
        }
    }
    if r.packages.is_empty() {
        println!("\nno lockfile found - run your package manager so versions can be resolved");
        return;
    }
    if offline {
        println!("\nadvisory database not consulted (--offline)");
        return;
    }
    if let Some(err) = &r.error {
        // the resolution above still stands; only the assessment is missing
        println!("\nvulnerabilities: not assessed - {err}");
        return;
    }
    let runtime = r.runtime_findings().len();
    let dev = r.findings.len() - runtime;
    if r.findings.is_empty() {
        println!("\nvulnerabilities: none known against {} package(s)", r.packages.len());
        return;
    }
    println!("\nvulnerabilities: {} ({runtime} runtime, {dev} dev-only)", r.findings.len());
    for f in &r.findings {
        let p = &f.package;
        let scope = if p.dev { ", dev" } else { "" };
        let reach = if p.direct { "direct" } else { "transitive" };
        println!(
            "\n  [{}] {} {} ({}{scope}, {reach})",
            f.advisory.severity.to_uppercase(),
            p.name,
            p.version,
            p.ecosystem.label()
        );
        println!("        {}", f.advisory.summary);
        match &f.advisory.fixed {
            Some(v) => println!("        fixed in {v}"),
            None => println!("        no fixed version published"),
        }
        println!("        {} {}", f.advisory.id, f.advisory.url);
    }
}

fn print_prompts_text(r: &codecache::PromptsReport) {
    let c = &r.counts;
    println!(
        "prompts: {} request(s) against {} (claude {}, copilot {}), base {}",
        c.turns, r.root, c.claude_turns, c.copilot_turns, r.base
    );
    for s in &r.sources {
        println!("source: {} - {} session(s) at {}", s.agent, s.sessions, s.location);
    }
    println!(
        "attributed: {} changed file(s), {} unexplained",
        c.attributed_files, c.unattributed_files
    );
    // the requests once, numbered
    let slot: std::collections::BTreeMap<&str, usize> = r
        .turns
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i + 1))
        .collect();
    for (i, t) in r.turns.iter().enumerate() {
        let edits = match t.edits.len() {
            0 => " (changed nothing)".to_string(),
            n => format!(" ({n} edit(s))"),
        };
        let agent = match &t.model {
            Some(m) => format!("{} [{m}]", t.agent),
            None => t.agent.clone(),
        };
        println!("#{} {} {}{edits}: {}", i + 1, agent, t.ts, t.prompt);
    }
    for (path, refs) in &r.attributed {
        // the evidence is part of the answer, not a footnote: a temporal match
        // is a guess and should read as one
        let cited: Vec<String> = refs
            .iter()
            .map(|p| {
                let span = match p.lines {
                    Some([s, e]) => format!("L{s}-{e} "),
                    None => String::new(),
                };
                let n = slot.get(p.turn.as_str()).copied().unwrap_or(0);
                format!("{span}[{}] #{n}", p.evidence)
            })
            .collect();
        println!("{path}: {}", cited.join(", "));
    }
    for path in &r.unattributed {
        println!("unexplained: {path}");
    }
}

// `--optimal`: the quickest tests that between them run every change a test reaches, and the commands that run
// exactly them. As text every line but a command is a shell comment, so the answer reads as a list and runs as
// a script.
fn print_optimal(m: &codecache::changes::MinimalTests, format: OutputFormat) -> Result<()> {
    if matches!(format, OutputFormat::Json) {
        println!("{}", serde_json::to_string(m)?);
        return Ok(());
    }
    if m.tests.is_empty() {
        println!("# no changed function is known to be reached by a test, so there is no test to run");
        return Ok(());
    }
    println!(
        "# {} test(s) run {} of {} changed function(s), every one a test reaches - {} test(s) are tied to the change{}",
        m.tests.len(),
        m.functions,
        m.changed,
        m.candidates,
        if m.exact { "" } else { " (found greedily, not proven the quickest)" }
    );
    for t in &m.tests {
        let name = match &t.owner {
            Some(o) => format!("{o}.{}", t.test),
            None => t.test.clone(),
        };
        let took = t.duration_ms.map(|ms| format!(", took {ms}ms")).unwrap_or_default();
        println!("# {name} [{}{took}] at {}:{} - runs {} changed function(s)", t.kind, t.file, t.line, t.runs.len());
    }
    for c in &m.commands {
        let selects = c["selects"].as_u64().unwrap_or(0);
        let language = c["language"].as_str().unwrap_or("");
        match c["command"].as_str() {
            Some(command) => println!("{command}"),
            None => println!(
                "# no command for {selects} {language} test(s): {}",
                c["reason"].as_str().unwrap_or("no runner selects them by name")
            ),
        }
    }
    Ok(())
}

fn print_changes_text(r: &ChangesReport) {
    println!(
        "changes: {} service(s), base {} ({}..{})",
        r.services.len(),
        r.base,
        &r.base_sha[..r.base_sha.len().min(9)],
        &r.head_sha[..r.head_sha.len().min(9)]
    );
    println!(
        "changed: {} file(s), {} function(s)",
        r.counts.changed_files, r.counts.changed_functions
    );
    for e in &r.edges {
        // declared and detected are independent: declaring a dep never skips
        // the analysis, so an edge is often both
        let kind = match (e.declared, e.detected) {
            (true, true) => "declared+detected",
            (true, false) => "declared, no calls found",
            _ => "detected",
        };
        // name the evidence, so a reader can judge the edge
        let syms: Vec<String> = e
            .symbols
            .iter()
            .map(|s| format!("{} via {}", s.symbol, s.via))
            .collect();
        let syms = if syms.is_empty() {
            String::new()
        } else {
            format!(" ({})", syms.join(", "))
        };
        println!("edge: {} -> {} [{kind}]{syms}", e.from, e.to);
    }
    println!("test: {}", r.services_to_test.join(", "));
    // the quickest tests that run every change a test reaches - each one in the `ccc insights` trigger list too
    let m = &r.minimal_tests;
    if !m.tests.is_empty() {
        println!(
            "minimal tests: {} of {} tied to the change run {} of {} changed function(s), every one a test reaches{}",
            m.tests.len(),
            m.candidates,
            m.functions,
            m.changed,
            if m.exact { "" } else { " (found greedily, not proven the quickest)" }
        );
        for t in &m.tests {
            let name = match &t.owner {
                Some(o) => format!("{o}.{}", t.test),
                None => t.test.clone(),
            };
            let kind = match t.duration_ms {
                Some(ms) => format!("{}, took {ms}ms", t.kind),
                None => t.kind.to_string(),
            };
            println!("minimal: {name} [{kind}] at {}:{} (runs {} changed function(s))", t.file, t.line, t.runs.len());
        }
    }
    for f in r.changed_functions.iter().filter(|f| !f.tested_by.is_empty()) {
        println!(
            "covered: {}::{} L{}-{} (tested by: {})",
            f.file,
            f.function,
            f.lines[0],
            f.lines[1],
            f.tested_by.join(", ")
        );
    }
    let reachable = r.changed_functions.iter().filter(|f| f.coverage == codecache::changes::Coverage::Reachable);
    for f in reachable {
        println!(
            "reachable: {}::{} L{}-{} ({} call(s) below {})",
            f.file,
            f.function,
            f.lines[0],
            f.lines[1],
            f.distance.unwrap_or(0),
            f.reached_via.join(", ")
        );
    }
    // reached by test code that names no test, or only by calls that may reach another definition instead:
    // neither tested nor untested, and said as such
    let unattributed = r.changed_functions.iter().filter(|f| f.coverage == codecache::changes::Coverage::Unattributed);
    for f in unattributed {
        let at: Vec<String> = f
            .unattributed
            .iter()
            .map(|u| match &u.helper {
                Some(h) => format!("{h} at {}:{}", u.file, u.line),
                None => format!("top level of {}:{}", u.file, u.line),
            })
            .collect();
        println!(
            "unattributed: {}::{} L{}-{} (test code naming no test: {})",
            f.file,
            f.function,
            f.lines[0],
            f.lines[1],
            at.join(", ")
        );
    }
    let uncertain = r.changed_functions.iter().filter(|f| f.coverage == codecache::changes::Coverage::Uncertain);
    for f in uncertain {
        let maybe: Vec<&str> = f.maybe_tested_by.iter().map(|s| s.test.as_str()).collect();
        println!(
            "uncertain: {}::{} L{}-{} (a call that may reach another definition, from: {})",
            f.file,
            f.function,
            f.lines[0],
            f.lines[1],
            maybe.join(", ")
        );
    }
    if r.counts.unresolved_test_calls > 0 {
        println!(
            "unresolved test calls: {} (a call in test code that names nothing the map holds with evidence)",
            r.counts.unresolved_test_calls
        );
    }
    for f in &r.untested {
        println!(
            "untested: {}::{} L{}-{} (called from: {})",
            f.file,
            f.function,
            f.lines[0],
            f.lines[1],
            if f.called_from.is_empty() {
                "-".to_string()
            } else {
                f.called_from.join(", ")
            }
        );
    }
    for d in &r.deleted_functions {
        let name = match &d.owner {
            Some(o) => format!("{o}.{}", d.function),
            None => d.function.clone(),
        };
        let test = if d.test { " (a test)" } else { "" };
        println!("deleted: {}::{name} base L{}-{}{test}", d.file, d.lines[0], d.lines[1]);
    }
    for d in &r.changed_definitions {
        let side = if d.removed { "removed, base " } else { "" };
        println!("definition: {}::{} {} {side}L{}-{}", d.file, d.name, d.kind, d.lines[0], d.lines[1]);
    }
    for m in &r.module_code {
        let side = if m.removed { "removed, base " } else { "" };
        println!("module code: {} {side}L{}-{}", m.file, m.lines[0], m.lines[1]);
    }
    for u in &r.unresolved_calls {
        println!(
            "unresolved: {}::{} at {}:{} [{}]{}",
            u.from,
            u.symbol,
            u.file,
            u.line,
            u.reason,
            if u.candidates.is_empty() {
                String::new()
            } else {
                format!(" candidates: {}", u.candidates.join(", "))
            }
        );
    }
    if !r.unassigned_files.is_empty() {
        println!("unassigned: {}", r.unassigned_files.join(", "));
    }
    for u in &r.uncovered_projects {
        println!(
            "uncovered: {} ({}) - no service in .ccc/map.json covers it; `ccc init --dry-run` shows the service it would get",
            u.manifest, u.identity
        );
    }
    if let Some(d) = &r.deps {
        print!("{}", codecache::deps::text(d, &r.base));
    }
    if r.telemetry.instrumented || r.telemetry.error.is_some() {
        print!("{}", codecache::telemetry::text(&r.telemetry, &r.base));
    }
}

// Path as a forward-slash string (stable for CI output regardless of platform).
fn path_str(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

// title for a generated HTML report: the output file's stem
// (`ccc-changes-rust.html` -> `ccc-changes-rust`)
fn html_title(p: &Path) -> String {
    p.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("ccc-changes")
        .to_string()
}

// `corpus` is the rendered map to encode and `ccc` where the stream lands -
// beside the markdown when there is any, on its own when there is not
fn run_tokenize(
    corpus: &std::collections::BTreeMap<String, String>,
    ccc: &Path,
    encoding: &str,
) -> Result<()> {
    let enc = Encoding::parse(encoding)
        .ok_or_else(|| anyhow!("unknown encoding '{encoding}' (use o200k_base or cl100k_base)"))?;
    let report = codecache::tokenize(corpus, ccc, enc)?;
    println!(
        "Wrote {} ({} tokens from {} files, {} bytes, {} encoding; round-trip verified)",
        report.bin_path.display(),
        report.total_tokens,
        report.files,
        report.bytes,
        report.encoding.name(),
    );
    eprintln!(
        "note: these are APPROXIMATE tiktoken IDs - not compatible with Claude/Anthropic \
         (see tokens.json). For exact Claude counts use the count_tokens endpoint."
    );
    Ok(())
}

// Copy the running `ccc` binary into a directory on the user's PATH, `~/.local/bin` by default (no sudo).
// Warns but still succeeds if that dir isn't on `$PATH`, so the user knows to add it.
fn run_install(dir: Option<PathBuf>, force: bool) -> Result<ExitCode> {
    let src = std::env::current_exe()
        .context("could not determine the path to the running ccc binary")?;

    let target_dir = match dir {
        Some(d) => expand_tilde(&d),
        None => default_bin_dir()?,
    };
    let dest = target_dir.join("ccc");

    // Guard against copying the binary onto itself (`std::fs::copy` would
    // truncate it to zero bytes): if we're already running from `dest`, we're
    // done.
    if same_file(&src, &dest) {
        println!("ccc is already installed at {}", dest.display());
        return Ok(ExitCode::SUCCESS);
    }

    if dest.exists() && !force {
        return Err(anyhow!(
            "{} already exists; re-run with --force to overwrite",
            dest.display()
        ));
    }

    std::fs::create_dir_all(&target_dir)
        .with_context(|| format!("could not create {}", target_dir.display()))?;
    std::fs::copy(&src, &dest)
        .with_context(|| format!("could not copy {} -> {}", src.display(), dest.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("could not mark {} executable", dest.display()))?;
    }

    println!("Installed ccc to {}", dest.display());
    if !dir_on_path(&target_dir) {
        let d = target_dir.display();
        eprintln!(
            "note: {d} is not on your PATH. Add it to your shell profile, e.g.:\n    \
             echo 'export PATH=\"{d}:$PATH\"' >> ~/.profile"
        );
    }
    Ok(ExitCode::SUCCESS)
}

// `~/.local/bin` — the XDG user-local binary directory on Linux.
fn default_bin_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| anyhow!("HOME is not set; pass --dir to choose an install directory"))?;
    Ok(PathBuf::from(home).join(".local").join("bin"))
}

// Expand a leading `~` (or `~/`) to `$HOME`; leave other paths untouched.
fn expand_tilde(p: &Path) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    p.to_path_buf()
}

// True if both paths resolve to the same existing file.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

// True if `dir` is one of the entries in `$PATH`.
fn dir_on_path(dir: &Path) -> bool {
    let canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .any(|p| p.canonicalize().unwrap_or(p) == canon)
        })
        .unwrap_or(false)
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}
