use anyhow::Result;
use ccc_plugin::{Globals, Info};
use ccc_server::serve::{serve, SearchFlags, ServeOptions};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn info() -> Info {
    Info {
        name: "server".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api: ccc_plugin::API,
        description: "`ccc run` - the map served to agents over MCP and REST".into(),
        commands: vec!["run".into()],
        requires: vec![],
    }
}

#[derive(Parser)]
#[command(name = "ccc", bin_name = "ccc", about = "ccc's server plugin", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    globals: Globals,
}

#[derive(Subcommand)]
enum Command {
    // run the code map over HTTP for AI agents and people: REST endpoints
    // (/find /references /dependencies ...), an MCP endpoint at /mcp, and the
    // architecture visualiser at /vis
    Run {
        #[arg(default_value = ".")]
        path: PathBuf,
        // bind address (loopback by default; think twice before widening)
        #[arg(long, default_value = "127.0.0.1")]
        addr: String,
        // port to listen on (0 picks a free port, printed on startup)
        #[arg(long, default_value_t = 6767)]
        port: u16,
        // seconds between file-watch polls; the map auto-refreshes on change
        #[arg(long, default_value_t = 2)]
        watch_interval: u64,
        // disable file watching (rescan only via POST /refresh)
        #[arg(long)]
        no_watch: bool,
        // leave the human-facing UI off and serve the agent endpoints alone
        #[arg(long)]
        no_html: bool,
        // open the architecture visualiser in the browser - C4-style levels from
        // the system down to one function's logic, served at /vis with the html UI
        #[arg(long, conflicts_with = "no_html")]
        vis: bool,
        // what the `search` tool may reach: `allow` only urls matching a --search-url, `block` all but them, `none` any https url
        #[arg(long, default_value = "none", value_parser = ["none", "allow", "block"])]
        search_mode: String,
        // a url pattern (`https://docs.corp/**`) or host pattern (`*.corp.example`) the mode applies to - repeatable
        #[arg(long = "search-url", value_name = "PATTERN")]
        search_urls: Vec<String>,
        // a search page with `{query}` where the words go (`https://wiki.corp/search?q={query}`) - repeatable
        #[arg(long = "search-endpoint", value_name = "TEMPLATE")]
        search_endpoints: Vec<String>,
    },
}

fn main() -> ExitCode {
    ccc_plugin::serve::main(info(), None, || match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ccc: error: {e:#}");
            ExitCode::FAILURE
        }
    })
}

// the flags ccc took, applied before anything is parsed, so every map this process builds agrees
fn apply(g: &Globals) {
    ccc_lang::extract::ignore_skips(g.ignore_skip);
    if !g.no_parse_cache {
        ccc_map::parse_cache::enable();
    }
    ccc_coverage::observed::add_sources(g.observed.clone());
}

fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

fn run(cli: Cli) -> Result<ExitCode> {
    apply(&cli.globals);
    match cli.command {
        Command::Run { path, addr, port, watch_interval, no_watch, no_html, vis, search_mode, search_urls, search_endpoints } => {
            let watch = match no_watch || watch_interval == 0 {
                true => None,
                false => Some(std::time::Duration::from_secs(watch_interval)),
            };
            let opts = ServeOptions {
                addr,
                port,
                watch,
                html: !no_html,
                vis,
                search: SearchFlags { mode: search_mode, urls: search_urls, endpoints: search_endpoints },
                globals: cli.globals,
            };
            serve(&canonical(&path), &opts)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
