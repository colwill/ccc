use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

// source discovery
// ccc:skip
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

// the directory claude code keeps its transcripts in
// ccc:skip
pub fn claude_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("projects"));
    }
    home().map(|h| h.join(".claude").join("projects"))
}

// claude names a project directory after its path with the separators flattened
pub fn claude_slug(root: &Path) -> String {
    root.to_string_lossy()
        .chars()
        .map(|c| if c == '/' || c == '\\' || c == '.' { '-' } else { c })
        .collect()
}

// the first record of a transcript names the directory the session ran in.
// The slug is only a hint - this is the fact
// ccc:skip
fn transcript_cwd(path: &Path) -> Option<String> {
    use std::io::BufRead;
    // the cwd is in the first records, and a transcript can run to hundreds of megabytes
    let file = fs::File::open(path).ok()?;
    for line in std::io::BufReader::new(file).lines().take(50) {
        let v: Value = serde_json::from_str(&line.ok()?).ok()?;
        if let Some(cwd) = v.get("cwd").and_then(|c| c.as_str()) {
            return Some(cwd.to_string());
        }
    }
    None
}

// ccc:skip
pub fn jsonl_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    out.sort();
    out
}

// transcripts for this project: the slug first, then any other project
// directory whose sessions actually ran here
// ccc:skip
pub fn claude_transcripts(root: &Path) -> (Vec<PathBuf>, String) {
    let Some(base) = claude_root() else {
        return (Vec::new(), "<no home directory>".into());
    };
    let location = base.display().to_string();
    let want = root.to_string_lossy().to_string();
    let slug_dir = base.join(claude_slug(root));
    let mut found = jsonl_files(&slug_dir);
    if !found.is_empty() {
        return (found, location);
    }
    // the slug rule flattens `.` and `/` alike, so it can miss; fall back to
    // asking each transcript where it ran
    let Ok(entries) = fs::read_dir(&base) else {
        return (found, location);
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        for f in jsonl_files(&dir) {
            if transcript_cwd(&f).is_some_and(|c| c == want || c.starts_with(&format!("{want}/"))) {
                found.push(f);
            }
        }
    }
    (found, location)
}

// every VS Code flavour that keeps a `workspaceStorage`
// ccc:skip
fn vscode_user_dirs() -> Vec<PathBuf> {
    let Some(h) = home() else {
        return Vec::new();
    };
    let flavours = ["Code", "Code - Insiders", "VSCodium", "Cursor"];
    let mut roots = vec![
        h.join(".config"),
        h.join("Library").join("Application Support"),
    ];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(appdata));
    }
    let mut out = Vec::new();
    for r in roots {
        for f in flavours {
            let p = r.join(f).join("User");
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out
}

// copilot chat sessions for the workspace rooted here
// ccc:skip
pub(super) fn copilot_sessions(root: &Path) -> (Vec<PathBuf>, String) {
    let dirs = vscode_user_dirs();
    let location = dirs
        .first()
        .map(|d| d.join("workspaceStorage").display().to_string())
        .unwrap_or_else(|| "<no VS Code user directory>".into());
    let want = format!("file://{}", root.to_string_lossy());
    let mut out = Vec::new();
    for user in dirs {
        let storage = user.join("workspaceStorage");
        let Ok(entries) = fs::read_dir(&storage) else {
            continue;
        };
        let mut hashes: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        hashes.sort();
        for hash in hashes {
            let meta = hash.join("workspace.json");
            let Ok(raw) = fs::read_to_string(&meta) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let folder = v.get("folder").and_then(|f| f.as_str()).unwrap_or_default();
            if folder.trim_end_matches('/') != want.trim_end_matches('/') {
                continue;
            }
            out.extend(jsonl_files(&hash.join("chatSessions")));
        }
    }
    (out, location)
}
