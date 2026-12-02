use super::confine::{confine, confine_path, put, text_of};
use super::{staged, Changeset, Ctx, Outcome, Stage, Store, MAX_MOVE};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

// any other write - exact text replaced, a whole file written, or a file removed
#[allow(clippy::too_many_arguments)]
pub fn text(
    ctx: &Ctx,
    store: &mut Store,
    path: &str,
    old: Option<&str>,
    new: Option<&str>,
    all: bool,
    delete: bool,
    stage: &Stage,
) -> Result<Outcome, String> {
    staged(ctx, store, stage, |ctx, _, cs| {
        let (rel, _) = confine(ctx.root, path)?;
        let current = text_of(ctx.root, cs, &rel)?;
        let (after, what) = if delete {
            if current.is_none() {
                return Err(format!("{rel} does not exist"));
            }
            (None, "remove".to_string())
        } else {
            let new = new.ok_or("`new` is missing - pass the text to write, or delete=true")?;
            match old.filter(|o| !o.is_empty()) {
                Some(old) => {
                    let cur = current.ok_or_else(|| format!("{rel} does not exist - leave `old` out to create it"))?;
                    let n = cur.matches(old).count();
                    if n == 0 {
                        return Err(format!(
                            "`old` is not in {rel} - it must match exactly, whitespace and indentation included"
                        ));
                    }
                    if n > 1 && !all {
                        return Err(format!(
                            "`old` appears {n} times in {rel} - widen it with surrounding lines to pick one, or pass all=true"
                        ));
                    }
                    let replaced = if all { cur.replace(old, new) } else { cur.replacen(old, new, 1) };
                    (Some(replaced), format!("{} replacement(s)", if all { n } else { 1 }))
                }
                None => (
                    Some(new.to_string()),
                    if current.is_some() { "whole file rewritten" } else { "new file" }.to_string(),
                ),
            }
        };
        put(ctx.root, cs, &rel, after)?;
        cs.ops.push(format!("text {rel} ({what})"));
        Ok(format!(
            "# edit_text {rel} ({what}) -> changeset `{}` (staged, nothing written yet)\n",
            cs.id
        ))
    })
}

// moves a file, or a directory with every file under it, to a new path - each text goes over as it is and the old path is removed
pub fn move_path(ctx: &Ctx, store: &mut Store, from: &str, to: &str, stage: &Stage) -> Result<Outcome, String> {
    staged(ctx, store, stage, |ctx, _, cs| {
        let (src, _) = confine_path(ctx.root, from)?;
        let (dst, dst_abs) = confine_path(ctx.root, to)?;
        if src == dst {
            return Err(format!("`{src}` is already there - nothing to move"));
        }
        if dst.starts_with(&format!("{src}/")) {
            return Err(format!("`{dst}` is inside `{src}` - nothing can move into itself"));
        }
        // a file moves alone, a directory with every file under it
        let is_file = match cs.files.get(&src) {
            Some(fc) => fc.after.is_some(),
            None => ctx.root.join(&src).is_file(),
        };
        let olds: Vec<String> = if is_file {
            vec![src.clone()]
        } else {
            files_under(ctx.root, cs, &src)?.into_iter().collect()
        };
        if olds.is_empty() {
            return Err(format!("`{src}` does not exist - nothing to move"));
        }
        if olds.len() > MAX_MOVE {
            return Err(format!(
                "`{src}` holds {} files - one move carries at most {MAX_MOVE}, so move its parts one by one",
                olds.len()
            ));
        }
        // the path it becomes must be free - an empty directory may stand there
        let inside = format!("{dst}/");
        let taken = match cs.files.get(&dst) {
            Some(fc) => fc.after.is_some(),
            None => dst_abs.is_file() || fs::read_dir(&dst_abs).is_ok_and(|mut d| d.next().is_some()),
        } || cs.files.iter().any(|(rel, fc)| fc.after.is_some() && rel.starts_with(&inside));
        if taken {
            return Err(format!("`{dst}` already exists - `to` is the path `{src}` becomes, so it must be free"));
        }
        for old in &olds {
            let (new, _) = confine(ctx.root, &format!("{dst}{}", &old[src.len()..]))?;
            let text = match cs.files.get(old) {
                Some(fc) => fc.after.clone(),
                None => {
                    let (_, abs) = confine(ctx.root, old)?;
                    match fs::read_to_string(&abs) {
                        Ok(t) => Some(t),
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                            return Err(format!("`{old}` is not text - the edit tools carry text only, so nothing was moved"));
                        }
                        Err(e) => return Err(format!("reading {old}: {e}")),
                    }
                }
            };
            if text_of(ctx.root, cs, &new)?.is_some() {
                return Err(format!("`{new}` already exists - nothing was moved"));
            }
            put(ctx.root, cs, &new, text)?;
            put(ctx.root, cs, old, None)?;
            // a file moved twice keeps where it first came from
            let first = cs.moved.remove(old).unwrap_or_else(|| old.clone());
            if first != new {
                cs.moved.insert(new, first);
            }
        }
        let n = olds.len();
        cs.ops.push(format!("move {src} -> {dst} ({n} file(s))"));
        Ok(format!(
            "# edit_move {src} -> {dst} ({n} file(s)) -> changeset `{}` (staged, nothing written yet)\n",
            cs.id
        ))
    })
}

// every file under a directory as this changeset leaves it - a symlink inside is refused, since moving it could carry a write outside the project
fn files_under(root: &Path, cs: &Changeset, dir: &str) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.join(dir)];
    while let Some(at) = stack.pop() {
        let entries = match fs::read_dir(&at) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("reading {}: {e}", at.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| format!("reading {}: {e}", at.display()))?;
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let kind = entry.file_type().map_err(|e| format!("reading {rel}: {e}"))?;
            if kind.is_symlink() {
                return Err(format!("`{rel}` is a symlink - a move could carry a write outside the project, so nothing was moved"));
            }
            if kind.is_dir() {
                stack.push(path);
            } else {
                out.insert(rel);
            }
        }
    }
    let prefix = format!("{dir}/");
    for (rel, fc) in cs.files.iter().filter(|(rel, _)| rel.starts_with(&prefix)) {
        if fc.after.is_some() {
            out.insert(rel.clone());
        } else {
            out.remove(rel);
        }
    }
    Ok(out)
}
