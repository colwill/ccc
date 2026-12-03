use super::detect::{detect, Plan};
use crate::config::{ChangesConfig, CONFIG_NAME};
use anyhow::{bail, Result};
use std::fs;
use std::path::{Path, PathBuf};

// Write the detected map, and hand back the plan behind it so the caller can
// say what it decided. An existing map is a person's work and is never replaced.
pub fn init_config(root: &Path) -> Result<(PathBuf, Plan)> {
    if let Some(existing) = ChangesConfig::path(root) {
        bail!(
            "{} already exists; edit or remove it first",
            existing.display()
        );
    }
    let plan = detect(root)?;
    if plan.services.is_empty() {
        bail!("no supported source files found under {}", root.display());
    }
    let path = root.join(".ccc").join(CONFIG_NAME);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, plan.map_json())?;
    Ok((path, plan))
}
