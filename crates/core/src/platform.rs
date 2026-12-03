use std::path::PathBuf;

// what every ccc on this machine shares - the user's cache, never a temp dir a reboot clears; `CCC_CACHE_DIR` moves it
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CCC_CACHE_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = || std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|h| !h.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("ccc").join("cache"));
    }
    if cfg!(target_os = "macos") {
        return home().map(|h| h.join("Library").join("Caches").join("ccc"));
    }
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".cache")))
        .map(|d| d.join("ccc"))
}

// what ccc keeps on this machine that is not a cache - the plugins `ccc add` fetched, which a
// cache clean-up must not take - `CCC_DATA_DIR` moves it
pub fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CCC_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = || std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|h| !h.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("ccc"));
    }
    if cfg!(target_os = "macos") {
        return home().map(|h| h.join("Library").join("Application Support").join("ccc"));
    }
    std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".local").join("share")))
        .map(|d| d.join("ccc"))
}

// open `url` in the user's browser without waiting on it
pub fn open_in_browser(url: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(target_os = "windows") {
        // the empty string is `start`'s window-title argument; without it a
        // quoted URL would be taken as the title
        ("cmd", &["/C", "start", ""])
    } else {
        ("xdg-open", &[])
    };
    Command::new(program)
        .args(args)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|e| format!("{program}: {e}"))
}
