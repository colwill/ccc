use anyhow::Result;
use ccc_agents::{pr_summary, violations};
use ccc_plugin::{Globals, Info};
use ccc_prompts::prompts::{prompts, PromptsOptions};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn info() -> Info {
    Info {
        name: "agents".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api: ccc_plugin::API,
        description: "agents read from their transcripts - PR summaries and rule violations".into(),
        commands: vec!["pr-summary".into(), "violations".into()],
        requires: vec![],
    }
}

#[derive(Parser)]
#[command(name = "ccc", bin_name = "ccc", about = "ccc's agents plugin", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    globals: Globals,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
}

#[derive(Subcommand)]
enum Command {
    // markdown a PR description can be built from - the same base/agent/session/model filters as `ccc prompts`
    PrSummary {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        base: Option<String>,
        #[arg(long, value_name = "NAME")]
        agent: Option<String>,
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        #[arg(long, value_name = "NAME")]
        model: Option<String>,
        #[arg(long, value_name = "DAYS")]
        since: Option<u64>,
        #[arg(long)]
        worktree: bool,
    },
    // where agents broke ccc's rules - writes around its edit tools, exploring with the shell, the web outside `search` - read from their transcripts
    Violations {
        #[arg(default_value = ".")]
        path: PathBuf,
        // only calls from the last DAYS days
        #[arg(long, value_name = "DAYS")]
        since: Option<u64>,
        // only this session
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        // only these rules - repeatable
        #[arg(long = "rule", value_name = "RULE", value_parser = ["writes-outside-ccc", "shell-exploration", "web-outside-search", "blocked-url"])]
        rules: Vec<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        // exit non-zero when any violation is found
        #[arg(long)]
        fail: bool,
    },
}

fn main() -> ExitCode {
    ccc_plugin::serve::main(info(), Some(ccc_agents::extension::handler()), || match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ccc: error: {e:#}");
            ExitCode::FAILURE
        }
    })
}

fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::PrSummary { path, base, agent, session, model, since, worktree } => {
            let opts = PromptsOptions { base, worktree, agent, since_days: since, record: false, session, model };
            opts.check()?;
            let report = prompts(&canonical(&path), &ccc_core::paths::path_str(&path), &opts)?;
            print!("{}", pr_summary::markdown(&report, None, 0));
            Ok(ExitCode::SUCCESS)
        }
        Command::Violations { path, since, session, rules, format, fail } => {
            let opts = violations::Options { since_days: since, session, rules: rules.iter().filter_map(|r| violations::Rule::parse(r)).collect() };
            let report = violations::check(&canonical(&path), &opts);
            match format {
                OutputFormat::Json => println!("{}", serde_json::to_string(&report)?),
                OutputFormat::Text => print!("{}", violations::text(&report)),
            }
            Ok(if fail && !report.violations.is_empty() { ExitCode::FAILURE } else { ExitCode::SUCCESS })
        }
    }
}
