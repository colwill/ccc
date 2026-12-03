use anyhow::Result;
use ccc_plugin::{Globals, Info};
use ccc_replay::{replay, runccc, voice};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn info() -> Info {
    Info {
        name: "replay".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api: ccc_plugin::API,
        description: "replays of agent sessions kept beside each branch, their narration, and the runccc key service".into(),
        commands: ["replay", "voice", "login", "logout", "whoami", "hook"].map(String::from).to_vec(),
        // the visualiser's timeline writes the feed a replay is saved from, and plays it back
        requires: vec!["vis".into()],
    }
}

#[derive(Parser)]
#[command(name = "ccc", bin_name = "ccc", about = "ccc's replay plugin", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    globals: Globals,
}

#[derive(Subcommand)]
enum Command {
    // Replays of what agents did on a branch, kept under `refs/ccc/replay/<branch>`
    // - beside the branches, never in them, so a merge cannot carry one to the
    // default branch. Recording is opt-in per repository (`ccc replay enable`);
    // once on, the pre-push hook it installs saves each branch's replay as
    // it is pushed, with anything that looks like a secret taken out first.
    Replay {
        #[command(subcommand)]
        action: ReplayCommand,
    },
    // what ccc's git hooks run - not for calling by hand
    #[command(hide = true)]
    Hook {
        #[command(subcommand)]
        action: HookCommand,
    },
    // the narration voice the visualiser reads replays with - downloaded once, shared by every ccc on this machine
    Voice {
        #[command(subcommand)]
        action: VoiceCommand,
    },
    // sign in to runccc, the key service a team's replays are encrypted through - a code to approve in the browser
    Login {
        // the repository whose `.ccc/map.json` names the service - runccc's own where it names none
        #[arg(default_value = ".")]
        path: PathBuf,
        // a json line with the code, then one with who signed in, the page left for the caller to open - what the VS Code extension reads
        #[arg(long)]
        json: bool,
    },
    // sign out of runccc on this machine - the token revoked, and the keys it fetched forgotten
    Logout {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    // who is signed in to runccc here, their teams, and the project this repository's replays are encrypted to
    Whoami {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
}

#[derive(Subcommand)]
enum ReplayCommand {
    // save the branch's new steps to its replay ref, and push it beside the branch
    Save {
        #[arg(default_value = ".")]
        path: PathBuf,
        // the branch to save - the one checked out when left out
        #[arg(long)]
        branch: Option<String>,
        // where to push it - the branch's upstream remote, else `origin`
        #[arg(long)]
        remote: Option<String>,
        // keep it local: write the ref, push nothing
        #[arg(long)]
        no_push: bool,
        // save one for the default branch too, which keeps none unless asked to
        #[arg(long)]
        default_branch: bool,
        // say nothing when nothing was saved - for the hook
        #[arg(long)]
        quiet: bool,
    },
    // install the pre-push hook that checks each push for secrets and saves its replay where recording is on
    Install {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    // turn session recording on for this repository: agent sessions are kept as
    // replays beside the branches and pushed with them - never to a remote anyone
    // can read unless `.ccc/map.json` allows it, and with anything that looks
    // like a secret taken out first
    Enable {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    // turn session recording off for this repository - replays already saved stay where they are
    Disable {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    // whether recording is on here, and how far a pushed replay would travel
    Status {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum HookCommand {
    // a push: git's refs on stdin, the remote's name and address as arguments
    PrePush { remote: String, url: Option<String> },
}

#[derive(Subcommand)]
enum VoiceCommand {
    // where the voice stands - downloaded or not, and where it is kept
    Status,
    // download it now, rather than when the visualiser first asks
    Download,
    // remove it, and every line it read, from this machine
    Remove,
}

fn main() -> ExitCode {
    ccc_plugin::serve::main(info(), Some(ccc_replay::extension::handler()), || match run(Cli::parse()) {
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
        Command::Replay { action } => replay_command(action),
        Command::Hook { action: HookCommand::PrePush { remote, url: _ } } => {
            let mut updates = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut updates);
            // git runs a hook at the top of the working tree
            eprint!("{}", replay::pre_push(&canonical(Path::new(".")), &remote, &updates));
            Ok(ExitCode::SUCCESS)
        }
        Command::Voice { action } => voice_command(action),
        Command::Login { path, json } => {
            let client = runccc::client_for(&canonical(&path));
            let signed = client.login(&runccc::this_machine(), !json, &mut |code| {
                if json {
                    println!("{}", serde_json::to_string(code).unwrap_or_default());
                } else {
                    eprintln!("{}", client.asking(code));
                }
            })?;
            if json {
                println!("{}", serde_json::json!({ "login": signed.login, "service": client.base }));
            } else {
                println!("ccc: signed in to runccc as {} ({})", signed.login, client.base);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Logout { path } => {
            let client = runccc::client_for(&canonical(&path));
            match client.logout()? {
                None => println!("ccc: not signed in to runccc ({})", client.base),
                Some((login, None)) => println!("ccc: signed out of runccc - {login}'s token is revoked, and forgotten here"),
                Some((login, Some(why))) => println!(
                    "ccc: signed out of runccc here, but the service could not be told ({why}) - revoke {login}'s token on its settings page"
                ),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Whoami { path } => whoami(&canonical(&path)),
    }
}

fn replay_command(action: ReplayCommand) -> Result<ExitCode> {
    match action {
        ReplayCommand::Save { path, branch, remote, no_push, default_branch, quiet } => {
            let opts = replay::SaveOptions { branch, remote, push: !no_push, default_branch };
            let saved = replay::save(&canonical(&path), &opts)?;
            if !quiet || saved.news() {
                println!("{}", saved.describe());
            }
        }
        ReplayCommand::Install { path } => println!("{}", replay::install_hook(&canonical(&path))?.describe()),
        ReplayCommand::Enable { path } => {
            let root = canonical(&path);
            println!("{}", replay::set_consent(&root, true)?.describe());
            println!("{}", replay::explain(&root));
        }
        ReplayCommand::Disable { path } => {
            let root = canonical(&path);
            replay::set_consent(&root, false)?;
            println!("{}", replay::explain(&root));
        }
        ReplayCommand::Status { path, json } => {
            let root = canonical(&path);
            match json {
                true => println!("{}", replay::status(&root)),
                false => println!("{}", replay::explain(&root)),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn voice_command(action: VoiceCommand) -> Result<ExitCode> {
    let mb = |b: u64| b as f64 / 1e6;
    match action {
        VoiceCommand::Status => {
            let s = voice::status();
            println!("voice: {} - {:.0} of {:.0} MB", s["state"].as_str().unwrap_or("?"), mb(s["done"].as_u64().unwrap_or(0)), mb(voice::total()));
            if let Some(dir) = s["dir"].as_str() {
                println!("kept in {dir}, shared by every ccc on this machine");
            }
            if let Some(e) = s["error"].as_str() {
                println!("the last download stopped: {e}");
            }
        }
        VoiceCommand::Download => {
            let mut last = 0u64;
            voice::download_now(|done, total| {
                let pct = done * 100 / total.max(1);
                if pct != last {
                    last = pct;
                    eprint!("\rdownloading the voice: {pct}% of {:.0} MB", mb(total));
                }
            })?;
            eprintln!();
            println!("voice: ready");
        }
        VoiceCommand::Remove => println!("voice: removed, {:.0} MB freed", mb(voice::remove()?)),
    }
    Ok(ExitCode::SUCCESS)
}

fn whoami(root: &Path) -> Result<ExitCode> {
    let client = runccc::client_for(root);
    let me = match client.me() {
        Ok(me) => me,
        Err(why) => {
            println!("ccc: {why}");
            return Ok(ExitCode::FAILURE);
        }
    };
    println!("ccc: signed in to runccc as {} ({})", me["login"].as_str().unwrap_or("?"), client.base);
    let teams: Vec<String> = me["teams"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| format!("{} ({})", t["slug"].as_str().unwrap_or("?"), t["role"].as_str().unwrap_or("member")))
        .collect();
    println!("ccc: teams: {}", if teams.is_empty() { "none yet".to_string() } else { teams.join(", ") });
    match runccc::team(root) {
        Ok(Some(team)) => match team.client.keys(&team.project) {
            Ok((keys, _)) => println!(
                "ccc: replays here are encrypted to {} (team {}, {}) - key v{}, {}",
                keys.project, keys.team, keys.name, keys.current, keys.status
            ),
            Err(why) => println!("ccc: replays here are encrypted to {} - {why}", team.project),
        },
        Ok(None) => {}
        Err(why) => println!("ccc: {why}"),
    }
    Ok(ExitCode::SUCCESS)
}
