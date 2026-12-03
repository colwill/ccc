use super::save::{save, SaveOptions};
use super::{branch_of, consent, git, is_repo, remote_for, share, Consent, HOOK_MARK};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

// where ccc's pre-push hook stands
#[derive(Debug)]
pub enum Hook {
    // written now
    Installed(PathBuf),
    // already there, brought up to date
    Present(PathBuf),
    // a hook ccc did not write is there, and is left alone
    Foreign(PathBuf),
    // turned off with `git config ccc.replay false`
    Off,
    NotRepo,
}

impl Hook {
    pub fn describe(&self) -> String {
        match self {
            Hook::Installed(p) => format!(
                "ccc: each push is now checked for anything that looks like a secret, and saves its branch's replay where recording is on (hook at {})",
                p.display()
            ),
            Hook::Present(p) => format!(
                "ccc: each push is checked for anything that looks like a secret, and saves its branch's replay where recording is on (hook at {})",
                p.display()
            ),
            Hook::Foreign(p) => format!(
                "ccc: {} is not ccc's, so it was left alone - add `ccc hook pre-push \"$1\" \"$2\"` to it to check pushes for secrets and keep replays",
                p.display()
            ),
            Hook::Off => "ccc: the pre-push hook is off here (`git config ccc.replay false` and `ccc.secrets false`)".into(),
            Hook::NotRepo => "ccc: not a git repository - there is no push to save a replay with".into(),
        }
    }
}

// The pre-push hook script: warns of secrets each branch sends, saves its replay where recording is on.
// It calls the ccc that wrote it (`CCC_BIN`), else the one on the PATH, and never stops the push.
fn hook_script() -> String {
    let exe = std::env::var_os(ccc_plugin::ENV_BIN)
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .map(|p| p.to_string_lossy().replace('\'', r"'\''"))
        .unwrap_or_default();
    format!(
        r#"#!/bin/sh
{HOOK_MARK}, to refs/ccc/replay/<branch> beside it, where
# recording is on (`ccc replay enable`), and warns of anything that looks like a
# secret in what is pushed (`git config ccc.secrets false` turns that off).
# Written by ccc, and it never stops a push.
ccc='{exe}'
[ -x "$ccc" ] || ccc="$(command -v ccc)" || exit 0
"$ccc" hook pre-push "$1" "$2" || true
exit 0
"#
    )
}

// What ccc's pre-push hook does with one push: warn of secrets in what each branch sends, and save its
// replay where recording is on. It never stops the push; what it says goes to the person pushing.
pub fn pre_push(root: &Path, remote: &str, updates: &str) -> String {
    let off = |k: &str| git(root, &["config", "--bool", k]).as_deref() == Some("false");
    let mut out = String::new();
    for line in updates.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [local_ref, local_sha, _, remote_sha] = parts[..] else { continue };
        let Some(branch) = local_ref.strip_prefix("refs/heads/") else { continue };
        // a branch being deleted sends nothing
        if !local_sha.bytes().any(|b| b != b'0') {
            continue;
        }
        if !off("ccc.secrets") {
            out.push_str(&warn_secrets(branch, remote, &crate::secrets::pushed(root, remote, local_sha, remote_sha)));
        }
        if consent(root) == Consent::On {
            let opts = SaveOptions { branch: Some(branch.to_string()), remote: Some(remote.to_string()), push: true, default_branch: false };
            match save(root, &opts) {
                Ok(saved) if saved.news() => out.push_str(&format!("{}\n", saved.describe())),
                Ok(_) => {}
                Err(e) => out.push_str(&format!("ccc: the replay of {branch} was not saved: {e:#}\n")),
            }
        }
    }
    out
}

// what a push sends that looks like a credential, said before it lands
fn warn_secrets(branch: &str, remote: &str, found: &[crate::secrets::Finding]) -> String {
    if found.is_empty() {
        return String::new();
    }
    let mut out = format!("ccc: warning - pushing {branch} to {remote} sends {} line(s) that look like a secret:\n", found.len());
    for f in found.iter().take(10) {
        out.push_str(&format!("ccc:   {}:{} {} {}\n", f.file, f.line, f.what, f.evidence));
    }
    if found.len() > 10 {
        out.push_str(&format!("ccc:   and {} more\n", found.len() - 10));
    }
    out.push_str(
        "ccc: once pushed it stays in the remote's history - if one is real, take it out of these commits and rotate it.\n\
         ccc: a line marked `ccc:allow-secret` is meant to be there and is not reported.\n",
    );
    out
}

// Install the pre-push hook - unless a hook ccc did not write is there
// already, or both of its jobs are turned off.
pub fn install_hook(root: &Path) -> Result<Hook> {
    if !is_repo(root) {
        return Ok(Hook::NotRepo);
    }
    let off = |k: &str| git(root, &["config", "--bool", k]).as_deref() == Some("false");
    if off("ccc.replay") && off("ccc.secrets") {
        return Ok(Hook::Off);
    }
    let hooks = root.join(git(root, &["rev-parse", "--git-path", "hooks"]).context("finding git's hooks")?);
    let file = hooks.join("pre-push");
    let state = match std::fs::read_to_string(&file) {
        Ok(text) if !text.contains(HOOK_MARK) => return Ok(Hook::Foreign(file)),
        // rewritten when ccc moves, so it calls the ccc that runs now
        Ok(text) if text == hook_script() => return Ok(Hook::Present(file)),
        Ok(_) => Hook::Present(file.clone()),
        Err(_) => Hook::Installed(file.clone()),
    };
    std::fs::create_dir_all(&hooks)?;
    std::fs::write(&file, hook_script())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    if consent(root) == Consent::On {
        if let Some(r) = branch_of(root).and_then(|b| remote_for(root, &b)) {
            share(root, &r);
        }
    }
    Ok(state)
}
