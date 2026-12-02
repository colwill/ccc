use super::{Changeset, FileChange, CCC_WRITABLE};
use std::fs;
use std::path::{Component, Path, PathBuf};

// path safety

// a project-relative path resolved inside the root - no `..`, no symlink on the way, never `.git`, only hand-edited `.ccc` files
pub fn confine(root: &Path, raw: &str) -> Result<(String, PathBuf), String> {
    let (rel, abs) = confine_path(root, raw)?;
    if abs.is_dir() {
        return Err(format!("`{rel}` is a directory, not a file"));
    }
    Ok((rel, abs))
}

// the same checks for a path that may name a directory - what a move carries
pub(super) fn confine_path(root: &Path, raw: &str) -> Result<(String, PathBuf), String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err("an empty path names no file".into());
    }
    let p = Path::new(raw);
    let rel = if p.is_absolute() {
        let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        p.strip_prefix(root)
            .or_else(|_| p.strip_prefix(&canon))
            .map_err(|_| format!("`{raw}` is outside the project root - writes stay inside it"))?
            .to_path_buf()
    } else {
        p.to_path_buf()
    };
    let mut clean = PathBuf::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => clean.push(s),
            Component::CurDir => {}
            _ => return Err(format!("`{raw}` climbs out of the project root - `..` is refused")),
        }
    }
    let rel_str = clean.to_string_lossy().replace('\\', "/");
    if rel_str.is_empty() {
        return Err(format!("`{raw}` names the project root, not a file"));
    }
    let parts: Vec<String> = clean
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.iter().any(|s| s == ".git") {
        return Err(format!("`{rel_str}` is inside `.git` - git's own files are never written"));
    }
    if parts[0] == ".ccc" && !(parts.len() == 2 && CCC_WRITABLE.contains(&parts[1].as_str())) {
        return Err(format!(
            "`{rel_str}` is generated or a ledger - only {} under `.ccc` are edited by hand",
            CCC_WRITABLE.join(" and ")
        ));
    }
    // no symlink between the root and the file, the file included
    let mut at = root.to_path_buf();
    for c in clean.components() {
        at.push(c);
        match fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!(
                    "`{rel_str}` goes through a symlink at `{}` - a write could land outside the project",
                    at.strip_prefix(root).unwrap_or(&at).display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("`{rel_str}`: {e}")),
        }
    }
    Ok((rel_str, root.join(&clean)))
}

// file text

// a file as this changeset would leave it - staged text first, then the disk
pub(super) fn text_of(root: &Path, cs: &Changeset, rel: &str) -> Result<Option<String>, String> {
    if let Some(fc) = cs.files.get(rel) {
        return Ok(fc.after.clone());
    }
    let (_, abs) = confine(root, rel)?;
    read_opt(&abs).map_err(|e| format!("reading {rel}: {e}"))
}

pub(super) fn read_opt(abs: &Path) -> std::io::Result<Option<String>> {
    match fs::read_to_string(abs) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// record a file's new text, keeping what was on disk when it was first staged
pub(super) fn put(root: &Path, cs: &mut Changeset, rel: &str, after: Option<String>) -> Result<(), String> {
    if let Some(fc) = cs.files.get_mut(rel) {
        fc.after = after;
        return Ok(());
    }
    let (_, abs) = confine(root, rel)?;
    let before = read_opt(&abs).map_err(|e| format!("reading {rel}: {e}"))?;
    cs.files.insert(rel.to_string(), FileChange { before, after });
    Ok(())
}

// sites carry the line the map saw on disk, so a file this changeset already reshaped cannot take another
pub(super) fn lines_stable(cs: &Changeset, rel: &str) -> Result<(), String> {
    if let Some(fc) = cs.files.get(rel) {
        let n = |t: &Option<String>| t.as_deref().map(|t| t.lines().count());
        if n(&fc.before) != n(&fc.after) {
            return Err(format!(
                "{rel} already gains or loses lines in changeset `{}` - apply it, look the sites up again, then stage this",
                cs.id
            ));
        }
    }
    Ok(())
}
