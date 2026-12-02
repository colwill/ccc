use crate::place::{self, read_record, record_path, Record};
use crate::{catalog, name_ok, program, Info, API};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// the manifest each release carries beside its files
pub const MANIFEST: &str = "plugins.json";
pub const SCHEMA: &str = "ccc-plugins/1";
// where the releases are
pub const REPO: &str = "https://github.com/colwill/ccc";
// a file past these is refused rather than fetched
const MAX_PLUGIN_BYTES: u64 = 256 << 20;
const MAX_MANIFEST_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: String,
    // the ccc release the plugins were built with
    pub ccc: String,
    pub plugins: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub info: Info,
    // by platform, as `platform()` names it
    pub assets: BTreeMap<String, Asset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

// this machine as release files name it - `linux-x86_64`, `macos-aarch64`, `windows-x86_64`
pub fn platform() -> String {
    let arch = match std::env::consts::ARCH {
        "arm" => "armv7",
        "x86" => "i686",
        a => a,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

// Where a release's files are: `CCC_PLUGINS_URL` - a mirror, or `file://` a local build - else
// the GitHub release tagged `tag`, `latest`, or by default the one `ccc_version` came from.
pub fn base_url(tag: Option<&str>, ccc_version: &str) -> Result<String> {
    if let Some(u) = std::env::var("CCC_PLUGINS_URL").ok().filter(|u| !u.trim().is_empty()) {
        if !(u.starts_with("https://") || u.starts_with("file://")) {
            bail!("CCC_PLUGINS_URL must be an https:// or file:// url, got '{u}'");
        }
        return Ok(format!("{}/", u.trim_end_matches('/')));
    }
    Ok(match tag {
        Some("latest") => format!("{REPO}/releases/latest/download/"),
        Some(t) => format!("{REPO}/releases/download/{t}/"),
        None => format!("{REPO}/releases/download/v{ccc_version}/"),
    })
}

// the manifest of the release at `base`
pub fn manifest(base: &str) -> Result<Manifest> {
    let url = format!("{base}{MANIFEST}");
    let text = ccc_core::fetch::fetch_limited(&url, None, MAX_MANIFEST_BYTES).with_context(|| format!("reading the release's plugin list ({url})"))?;
    let m: Manifest = serde_json::from_str(&text).with_context(|| format!("{url} is not a ccc plugin list"))?;
    if m.schema != SCHEMA {
        bail!("{url} is a {} list - this ccc reads {SCHEMA}", m.schema);
    }
    Ok(m)
}

// what `add` did with one plugin
#[derive(Debug, Clone, Serialize)]
pub struct Added {
    #[serde(flatten)]
    pub info: Info,
    pub path: PathBuf,
    // the version it replaced, if one was added before
    pub replaced: Option<String>,
    // already added at this version, and left as it was
    pub kept: bool,
    // added because another asked for it, not by name
    pub required_by: Option<String>,
}

// The plugins `names` names, and every plugin they require, from the release at `base` into `dir`.
// Nothing is placed unless all check out; one already added at the same version is kept unless `force`.
pub fn add(dir: &Path, base: &str, names: &[String], force: bool) -> Result<Vec<Added>> {
    for n in names {
        if !name_ok(n) {
            bail!("'{n}' is not a plugin name - plugins are named in lowercase letters, digits and dashes");
        }
    }
    let m = manifest(base)?;
    let here = platform();
    // the plugins asked for, then what each requires, each once
    let mut wanted: Vec<(&Entry, Option<String>)> = Vec::new();
    let mut queue: Vec<(String, Option<String>)> = names.iter().map(|n| (n.clone(), None)).collect();
    while let Some((name, by)) = queue.pop() {
        if wanted.iter().any(|(e, _)| e.info.name == name) {
            continue;
        }
        let Some(entry) = m.plugins.iter().find(|e| e.info.name == name) else {
            let known: Vec<&str> = m.plugins.iter().map(|e| e.info.name.as_str()).collect();
            bail!("the release at {base} has no plugin '{name}' - it has {}", known.join(", "));
        };
        if entry.info.api != API {
            bail!(
                "{name} {} speaks plugin protocol {} and this ccc speaks {API} - add it from the release that matches this ccc (leave out --release)",
                entry.info.version,
                entry.info.api
            );
        }
        if !entry.assets.contains_key(&here) {
            bail!("the release has no build of {name} for {here}");
        }
        queue.extend(entry.info.requires.iter().map(|r| (r.clone(), Some(name.clone()))));
        wanted.push((entry, by));
    }
    // requirements first, so a plugin is never there without what it needs
    wanted.reverse();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut out = Vec::new();
    for (entry, by) in wanted {
        let name = &entry.info.name;
        let path = dir.join(program(name));
        let before = read_record(dir, name).filter(|_| path.is_file());
        if !force && before.as_ref().is_some_and(|r| r.info.version == entry.info.version) {
            out.push(Added { info: entry.info.clone(), path, replaced: None, kept: true, required_by: by });
            continue;
        }
        let asset = &entry.assets[&here];
        let url = format!("{base}{}", asset.file);
        let info = fetch_checked(&url, asset, &path, &entry.info)?;
        let record = Record { info: info.clone(), source: url, sha256: asset.sha256.clone(), added: now() };
        std::fs::write(record_path(dir, name), serde_json::to_string_pretty(&record)?)?;
        out.push(Added { info, path, replaced: before.map(|r| r.info.version), kept: false, required_by: by });
    }
    Ok(out)
}

// one plugin's file fetched beside where it goes, checked, run once, and only then put in place
fn fetch_checked(url: &str, asset: &Asset, dest: &Path, want: &Info) -> Result<Info> {
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("plugin");
    let part = dest.with_file_name(format!("{stem}.part{}", std::env::consts::EXE_SUFFIX));
    ccc_core::fetch::download(url, &part, MAX_PLUGIN_BYTES)?;
    let checked = (|| -> Result<Info> {
        let bytes = std::fs::read(&part)?;
        if bytes.len() as u64 != asset.size {
            bail!("{url} came to {} bytes, not the {} the release lists", bytes.len(), asset.size);
        }
        let got: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if got != asset.sha256 {
            bail!("{url} does not match the sha256 the release lists for it ({got}, not {})", asset.sha256);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))?;
        }
        // a wrong-platform file or an error page saved as a program does not run, or says something else
        match place::ask(&part) {
            Some(info) if info.name == want.name && info.api == API => Ok(info),
            Some(info) => bail!("{url} says it is {} (protocol {}), not {} (protocol {API})", info.name, info.api, want.name),
            None => bail!("{url} does not run on this machine ({})", platform()),
        }
    })();
    let info = match checked {
        Ok(info) => info,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    // a running program cannot be replaced on Windows - moved aside, it can
    if cfg!(windows) && dest.exists() {
        let aside = dest.with_extension("old");
        let _ = std::fs::remove_file(&aside);
        std::fs::rename(dest, &aside).with_context(|| format!("moving the old {} aside - is it running?", dest.display()))?;
    }
    std::fs::rename(&part, dest).with_context(|| format!("putting {} in place", dest.display()))?;
    Ok(info)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// what `remove` did with one plugin
#[derive(Debug, Clone, Serialize)]
pub struct Removed {
    pub name: String,
    // the version it was, if `ccc add` had added it
    pub version: Option<String>,
    // added plugins that require it, left without it
    pub required_by: Vec<String>,
    // a copy beside ccc that is still found
    pub still_beside: Option<PathBuf>,
}

// the plugins `names` names taken out of `dir` - each program and its record
pub fn remove(dir: &Path, names: &[String]) -> Result<Vec<Removed>> {
    let mut out = Vec::new();
    for name in names {
        if !name_ok(name) {
            bail!("'{name}' is not a plugin name");
        }
        let path = dir.join(program(name));
        let rec = read_record(dir, name);
        if !path.exists() && rec.is_none() {
            let hint = match catalog::named(name) {
                Some(_) => "",
                None => " - `ccc plugins` lists what is added",
            };
            bail!("{name} is not added here{hint}");
        }
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        let _ = std::fs::remove_file(record_path(dir, name));
        let required_by = place::all()
            .into_iter()
            .filter(|f| f.info.name != *name && f.info.requires.iter().any(|r| r == name))
            .map(|f| f.info.name)
            .collect();
        let still_beside = place::locate(name).filter(|f| f.origin == place::Origin::Beside).map(|f| f.path);
        out.push(Removed { name: name.clone(), version: rec.map(|r| r.info.version), required_by, still_beside });
    }
    Ok(out)
}
