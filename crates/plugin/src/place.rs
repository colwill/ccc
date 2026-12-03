use crate::{catalog, name_ok, program, Info, API, ENV_BIN, ENV_VERSION, INFO_FLAG};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

// where `ccc add` keeps plugins - `CCC_PLUGIN_DIR` moves it
pub fn dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CCC_PLUGIN_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    ccc_core::platform::data_dir().map(|d| d.join("plugins"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    // beside the running ccc, built with it
    Beside,
    // fetched by `ccc add`
    Added,
}

// a plugin found here, and what it said it was
#[derive(Debug, Clone, Serialize)]
pub struct Found {
    #[serde(flatten)]
    pub info: Info,
    pub path: PathBuf,
    pub origin: Origin,
    // where `ccc add` fetched it from - none for one beside ccc
    pub source: Option<String>,
}

// what `ccc add` keeps beside a plugin
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    #[serde(flatten)]
    pub info: Info,
    pub source: String,
    pub sha256: String,
    // seconds since the epoch
    pub added: u64,
}

pub fn record_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

pub fn read_record(dir: &Path, name: &str) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(record_path(dir, name)).ok()?).ok()
}

// what a plugin's program says it is - none when it does not run here, or is not a ccc plugin
pub fn ask(path: &Path) -> Option<Info> {
    let out = Command::new(path).arg(INFO_FLAG).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

// the directory the running ccc is in
fn beside() -> Option<PathBuf> {
    std::env::current_exe().ok()?.canonicalize().ok()?.parent().map(Path::to_path_buf)
}

// a plugin beside ccc, asked what it is
fn beside_named(name: &str) -> Option<Found> {
    let path = beside()?.join(program(name));
    if !path.is_file() {
        return None;
    }
    let info = ask(&path).filter(|i| i.api == API && i.name == name)?;
    Some(Found { info, path, origin: Origin::Beside, source: None })
}

// a plugin `ccc add` added, read from its record
fn added_named(name: &str) -> Option<Found> {
    let dir = dir()?;
    let path = dir.join(program(name));
    if !path.is_file() {
        return None;
    }
    let rec = read_record(&dir, name)?;
    (rec.info.api == API && rec.info.name == name).then_some(Found { info: rec.info, path, origin: Origin::Added, source: Some(rec.source) })
}

// a plugin by name - beside ccc first, then one added; one that speaks another protocol is passed over
pub fn locate(name: &str) -> Option<Found> {
    if !name_ok(name) {
        return None;
    }
    beside_named(name).or_else(|| added_named(name))
}

// the names `ccc add` has records for
fn added_names() -> Vec<String> {
    let Some(Ok(entries)) = dir().map(std::fs::read_dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
        .filter(|n| name_ok(n))
        .collect()
}

// every plugin found here, by name - the release plugins beside ccc, and every one added
pub fn all() -> Vec<Found> {
    let mut names: Vec<String> = catalog::PLUGINS.iter().map(|p| p.name.to_string()).collect();
    names.extend(added_names());
    names.sort();
    names.dedup();
    names.iter().filter_map(|n| locate(n)).collect()
}

// the plugin that adds `command`: one of that name, else the release plugin that adds it, else one added that says it does
pub fn provider(command: &str) -> Option<Found> {
    let adds = |f: &Found| f.info.commands.iter().any(|c| c == command);
    if let Some(f) = locate(command).filter(adds) {
        return Some(f);
    }
    if let Some(f) = catalog::for_command(command).and_then(|p| locate(p.name)).filter(adds) {
        return Some(f);
    }
    added_names().iter().filter_map(|n| added_named(n)).find(adds)
}

// what a plugin is run with: the ccc that ran it, and that ccc's version
pub fn env(version: &str) -> Vec<(String, String)> {
    let mut out = vec![(ENV_VERSION.to_string(), version.to_string())];
    if let Ok(exe) = std::env::current_exe() {
        out.push((ENV_BIN.to_string(), exe.to_string_lossy().into_owned()));
    }
    out
}

impl Found {
    // A plugin command run in place of this process: `globals` are ccc's flags before it, `args` the rest.
    // On Unix the plugin takes over stdin, signals and exit code; this returns only if it could not start.
    pub fn exec(&self, version: &str, globals: &[String], args: &[OsString]) -> std::io::Result<ExitCode> {
        let mut cmd = Command::new(&self.path);
        cmd.args(globals).args(args).envs(env(version));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            Err(cmd.exec())
        }
        #[cfg(not(unix))]
        {
            let status = cmd.status()?;
            Ok(ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8))
        }
    }
}
