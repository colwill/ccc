pub mod catalog;
pub mod link;
pub mod page;
pub mod place;
pub mod release;
pub mod serve;
pub mod tools;

pub use link::{Fault, Hosted, Link, HELLO};
pub use place::{Found, Origin};
pub use serve::{Globals, Handler};

use serde::{Deserialize, Serialize};

// the protocol a plugin and the `ccc` that runs it share - a plugin that speaks another is refused
pub const API: u32 = 1;
// asked first: the plugin prints its `Info` as JSON and exits
pub const INFO_FLAG: &str = "--ccc-plugin";
// the plugin answers JSON lines on stdin with JSON lines on stdout until stdin closes
pub const SERVE_FLAG: &str = "--ccc-serve";
// the `ccc` that ran a plugin, so what the plugin writes - a git hook - calls ccc back rather than itself
pub const ENV_BIN: &str = "CCC_BIN";
// that ccc's version
pub const ENV_VERSION: &str = "CCC_VERSION";

// what a plugin says it is - answered to `--ccc-plugin`, and kept beside it when it is added
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Info {
    pub name: String,
    pub version: String,
    pub api: u32,
    pub description: String,
    // the `ccc` commands it adds
    #[serde(default)]
    pub commands: Vec<String>,
    // the plugins it needs added too
    #[serde(default)]
    pub requires: Vec<String>,
}

// the version of the ccc that ran this plugin - `fallback` when the plugin was run by hand
pub fn host_version(fallback: &str) -> String {
    std::env::var(ENV_VERSION).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| fallback.to_string())
}

// the program a plugin is
pub fn program(name: &str) -> String {
    format!("ccc-{name}{}", std::env::consts::EXE_SUFFIX)
}

// a name a plugin may have - it names files, so nothing that could step out of the plugin directory or read as an option
pub fn name_ok(name: &str) -> bool {
    name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests;
