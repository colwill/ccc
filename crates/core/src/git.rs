use anyhow::{anyhow, bail, Context, Result};
use std::fs;
use std::path::Path;
use std::process::Command;

// add `entry` to `.gitignore` under a `# why` line if it is not already covered
// ccc:skip
pub fn ignore_path(root: &Path, entry: &str, why: &str) -> Result<()> {
    use std::io::Write;

    let path = root.join(".gitignore");
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current.lines().any(|l| l.trim() == entry) {
        return Ok(());
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let lead = if current.is_empty() || current.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    writeln!(f, "{lead}\n# {why}\n{entry}")?;
    eprintln!("ccc: added {entry} to .gitignore so it stays out of git");
    Ok(())
}

// stdout of a git command run in `root`, as text
pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    let bytes = git_bytes(root, args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// stdout of a git command run in `root`, as bytes - for `-z` output
pub fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .context("running git (is it installed and on PATH?)")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

// stdout of a git command, or None when git is absent or the command failed -
// a missing blob and a missing git are both "this source does not hold it"
pub fn git_out(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

// does `r` name a commit here
pub fn ref_exists(root: &Path, r: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "--quiet", &format!("{r}^{{commit}}")])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

// The ref a branch is diffed against, and its merge-base with HEAD. With no
// ref given the first of origin/main, main, origin/master, master that exists.
pub fn resolve_base(root: &Path, base: Option<&str>) -> Result<(String, String)> {
    const AUTO: &[&str] = &["origin/main", "main", "origin/master", "master"];
    let label = match base {
        Some(b) => {
            if !ref_exists(root, b) {
                bail!(
                    "base ref '{b}' not found. In CI make sure history is fetched \
                     (actions/checkout with `fetch-depth: 0`)"
                );
            }
            b.to_string()
        }
        None => AUTO
            .iter()
            .find(|r| ref_exists(root, r))
            .map(|r| r.to_string())
            .ok_or_else(|| {
                anyhow!(
                    "no base ref found (tried {}); pass --base <ref>. In CI make \
                     sure history is fetched (actions/checkout with `fetch-depth: 0`)",
                    AUTO.join(", ")
                )
            })?,
    };
    let mb = git(root, &["merge-base", &label, "HEAD"])
        .with_context(|| format!("finding merge-base of '{label}' and HEAD"))?;
    Ok((label, mb.trim().to_string()))
}

// is `root` inside a git work tree
pub fn is_repo(root: &Path) -> bool {
    git_out(root, &["rev-parse", "--is-inside-work-tree"]).is_some_and(|s| s.trim() == "true")
}

// the branch checked out in `root` - none when HEAD is detached
pub fn branch_of(root: &Path) -> Option<String> {
    git_out(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).map(|b| b.trim().to_string()).filter(|b| !b.is_empty())
}

// a text stored as a git object - its id, or none when git will not take it
fn keep_blob(root: &Path, text: &str) -> Option<String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // the pipe closes as the handle goes, so git sees the end of the text
    child.stdin.take()?.write_all(text.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// What each side of a step's files held, as git objects, so a saved replay draws any side without
// the working tree. `kept` holds the texts already stored - the parts of one step share their sides.
pub fn texts_of(root: &Path, files: &[crate::step::FileText], kept: &mut std::collections::HashMap<u64, String>) -> serde_json::Value {
    let mut id = |text: &Option<String>| -> Option<String> {
        let text = text.as_deref()?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(text, &mut h);
        let key = std::hash::Hasher::finish(&h);
        if let Some(id) = kept.get(&key) {
            return Some(id.clone());
        }
        let id = keep_blob(root, text)?;
        kept.insert(key, id.clone());
        Some(id)
    };
    serde_json::json!(files
        .iter()
        .map(|f| serde_json::json!({"path": f.path, "before": id(&f.before), "after": id(&f.after)}))
        .collect::<Vec<_>>())
}

// a text `texts_of` kept, by its object id - none once git no longer holds it
pub fn blob_text(root: &Path, id: &str) -> Option<String> {
    git_out(root, &["cat-file", "blob", id])
}
