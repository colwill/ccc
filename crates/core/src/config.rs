use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

// service map config, under `.ccc/`
pub const CONFIG_NAME: &str = "map.json";

// The steps every ccc server on a project shares, beside the edit ledger:
// each server appends its own and reads the others', so a visualiser shows an
// agent's staged parts and looks whichever server the agent talks to.
pub const FEED_NAME: &str = "timeline.jsonl";

pub fn feed_path(root: &Path) -> PathBuf {
    root.join(".ccc").join(FEED_NAME)
}

// hand-maintained service map, `.ccc/map.json`
#[derive(Debug, Default, Deserialize)]
pub struct ChangesConfig {
    #[serde(default)]
    pub services: BTreeMap<String, Vec<String>>,
    // Declared relationships
    #[serde(default)]
    pub relatives: BTreeMap<String, Vec<String>>,
    // `.proto` schemas kept outside the project
    #[serde(default)]
    pub contracts: Vec<String>,
    // where a recorded run's `ccc-observed/1` records are read from - files, directories or urls
    #[serde(default)]
    pub observed: Vec<Source>,
    // paths ccc leaves out of the map and of every report, whether or not git tracks them - see `exclude::Exclude`
    #[serde(default)]
    pub exclude: Vec<String>,
    // Whether this project records replays at all, and what they may do. Without
    // the key nothing is recorded, whoever turned recording on: `"replays": {}`
    // is the project's yes, given here where the whole team sees it. Pushing one
    // to a remote anyone can read is allowed here too, or not at all.
    #[serde(default)]
    pub replays: Option<ReplaysConfig>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReplaysConfig {
    // push replays to a remote that answers without signing in - for a
    // company's own instance where every repository is readable company-wide.
    // A replay carries prompts and code, so this is never on by default.
    #[serde(default)]
    pub allow_public_remote: bool,
    // encrypt every replay to a runccc project's key, so only its team opens
    // one - wherever it is pushed. Set here, never on one machine, so no
    // teammate's ccc saves a replay in the clear.
    #[serde(default)]
    pub encrypt: Option<EncryptConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EncryptConfig {
    // the runccc project replays are sealed to - an id, not a secret
    pub project: String,
    // the key service's address - runccc's own when left out; `RUNCCC_URL` overrides both
    #[serde(default)]
    pub service: Option<String>,
}

// one place recorded-run records are read from, as `.ccc/map.json` names it - a file, a directory or a url
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Source {
    At(String),
    // `auth` is `env:NAME` - the variable holding a bearer token for a private url
    Authed {
        from: String,
        #[serde(default)]
        auth: Option<String>,
    },
}

impl Source {
    // where the records are, and the credential to read them with
    pub fn parts(&self) -> (&str, Option<&str>) {
        match self {
            Source::At(at) => (at, None),
            Source::Authed { from, auth } => (from, auth.as_deref()),
        }
    }
}

impl ChangesConfig {
    pub fn load(root: &Path) -> Result<ChangesConfig> {
        let Some(path) = Self::path(root) else {
            return Ok(ChangesConfig::default());
        };
        let raw =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&raw).with_context(|| format!("parsing {}", path.display()))
    }

    // `.ccc/map.json`, when the project has one
    pub fn path(root: &Path) -> Option<PathBuf> {
        let path = root.join(".ccc").join(CONFIG_NAME);
        path.is_file().then_some(path)
    }
}
