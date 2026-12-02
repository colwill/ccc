use anyhow::{bail, Context, Result};
use ccc_plugin::{catalog, place, release, Origin};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

// this ccc's version - the release `ccc add` fetches from unless told otherwise
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn plugin_dir() -> Result<PathBuf> {
    place::dir().context("there is nowhere to keep plugins here - set CCC_PLUGIN_DIR to a directory")
}

fn adds(commands: &[String]) -> String {
    match commands.is_empty() {
        true => String::new(),
        false => format!(" - adds ccc {}", commands.join(", ccc ")),
    }
}

// a plugin's own copy beside ccc is found before the one added, so adding one is not the whole story
fn shadowed_note(name: &str) {
    if let Some(f) = place::locate(name).filter(|f| f.origin == Origin::Beside) {
        eprintln!("note: the {} beside this ccc is found first - it was built with it", f.path.display());
    }
}

pub fn add(names: &[String], tag: Option<&str>, force: bool) -> Result<ExitCode> {
    let dir = plugin_dir()?;
    let base = release::base_url(tag, VERSION)?;
    for a in release::add(&dir, &base, names, force)? {
        let i = &a.info;
        let why = a.required_by.as_deref().map(|by| format!(" ({by} needs it)")).unwrap_or_default();
        if a.kept {
            println!("{} {} is already added{why} - --force fetches it again", i.name, i.version);
            continue;
        }
        match &a.replaced {
            Some(was) if *was != i.version => println!("added {} {} in place of {was}{why}{}", i.name, i.version, adds(&i.commands)),
            _ => println!("added {} {}{why}{}", i.name, i.version, adds(&i.commands)),
        }
        println!("  {}", a.path.display());
        shadowed_note(&i.name);
    }
    Ok(ExitCode::SUCCESS)
}

pub fn remove(names: &[String]) -> Result<ExitCode> {
    for r in release::remove(&plugin_dir()?, names)? {
        match &r.version {
            Some(v) => println!("removed {} {v}", r.name),
            None => println!("removed {}", r.name),
        }
        for by in &r.required_by {
            println!("  {by} needs it, and stops working until it is added again");
        }
        if let Some(p) = &r.still_beside {
            println!("  the {} beside this ccc is still found", p.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

// the plugins found here - and with `available`, what the release carries
pub fn list(available: bool, tag: Option<&str>, json: bool) -> Result<ExitCode> {
    let found = place::all();
    let missing: Vec<&catalog::Entry> = catalog::PLUGINS.iter().filter(|p| !found.iter().any(|f| f.info.name == p.name)).collect();
    let offered = match available {
        true => Some(release::manifest(&release::base_url(tag, VERSION)?)?),
        false => None,
    };
    if json {
        let v = serde_json::json!({
            "dir": place::dir(),
            "platform": release::platform(),
            "found": found,
            "missing": missing.iter().map(|p| p.name).collect::<Vec<_>>(),
            "available": offered.as_ref().map(|m| m.plugins.iter().map(|e| &e.info).collect::<Vec<_>>()),
        });
        println!("{v}");
        return Ok(ExitCode::SUCCESS);
    }
    if found.is_empty() {
        println!("no plugins found here");
    }
    for f in &found {
        let from = match f.origin {
            Origin::Beside => "beside ccc",
            Origin::Added => "added",
        };
        println!("{:<8} {:<8} {from:<10} {}{}", f.info.name, f.info.version, f.path.display(), adds(&f.info.commands));
    }
    if !missing.is_empty() && offered.is_none() {
        println!("\nnot added - `ccc add <plugin>`:");
        for p in &missing {
            println!("  {:<8} {}", p.name, p.what);
        }
    }
    if let Some(m) = &offered {
        let here = release::platform();
        println!("\nccc {}'s release carries:", m.ccc);
        for e in &m.plugins {
            let state = match found.iter().find(|f| f.info.name == e.info.name) {
                Some(f) if f.info.version == e.info.version => "added".to_string(),
                Some(f) => format!("{} here - `ccc add --force {}` replaces it", f.info.version, e.info.name),
                None if !e.assets.contains_key(&here) => format!("no build for {here}"),
                None => format!("`ccc add {}`", e.info.name),
            };
            println!("  {:<8} {:<8} {} ({state})", e.info.name, e.info.version, e.info.description);
        }
    }
    Ok(ExitCode::SUCCESS)
}

// A command ccc itself does not have: run by the plugin that adds it, which takes this process
// over. `globals` are the flags ccc took before the command; `args` the command and the rest.
pub fn dispatch(globals: &[String], args: &[OsString]) -> Result<ExitCode> {
    let name = args.first().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(found) = place::provider(&name) {
        return found.exec(VERSION, globals, args).with_context(|| format!("running {}", found.path.display()));
    }
    match catalog::for_command(&name) {
        Some(p) => bail!("`ccc {name}` comes with the {0} plugin, which is not added here - `ccc add {0}` adds it: {1}", p.name, p.what),
        None => bail!("'{name}' is not a ccc command - `ccc --help` lists them, and `ccc plugins --available` what plugins add"),
    }
}
