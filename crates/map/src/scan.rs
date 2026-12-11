use crate::languages::Language;
use crate::model::{Counts, FileCache};
use crate::{extract, naming, parse_cache, render};
use anyhow::{Context, Result};
use ccc_core::exclude::Exclude;
use ignore::WalkBuilder;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

// never source, whatever git says: version control, installed packages, virtualenvs, bytecode
pub const SKIP_DIRS: &[&str] = &[".ccc", ".github", ".git", ".hg", ".svn", "node_modules", ".venv", "venv", "__pycache__"];

// Where builds and package managers write by convention. The walk never enters one; in a git repository what
// git tracks, or would track, inside one is then read like any other file - a Go package called `build`, a
// vendored dependency checked in - while a `target/` git ignores stays out. Outside git they are skipped by
// name, and the scan says so.
pub const BUILD_DIRS: &[&str] = &["target", "dist", "build", "out", "vendor"];

// skip lage files
pub const MAX_FILE_BYTES: u64 = 2_000_000;

// what a skip says of a path `.ccc/map.json`'s `exclude` leaves out
pub const EXCLUDED: &str = "excluded by .ccc/map.json";

pub struct ScanReport {
    pub files: usize,
    pub totals: Counts,
    // The markdown as rendered, kept only when it was written
    pub rendered: BTreeMap<String, String>,
    // where the markdown was written
    pub out_dir: Option<PathBuf>,
    // source the map does not hold, and why
    pub skipped: Vec<Skipped>,
}

// a source file, or a whole directory, the map does not hold, and why
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    // relative to the root, `/`-separated; a directory ends in `/`
    pub path: String,
    pub reason: String,
}

// Discover supported source files under `root`
pub fn collect_files(root: &Path) -> Result<Vec<PathBuf>> {
    Ok(discover(root)?.0)
}

// `collect_files`, with what it passed over: a file too large to parse, and outside git a build directory
pub fn discover(root: &Path) -> Result<(Vec<PathBuf>, Vec<Skipped>)> {
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    // What `.ccc/map.json` leaves out, tracked by git or not. A map.json that cannot be read leaves nothing out
    // and says so: what it meant to leave out shows, rather than the map going missing.
    let exclude = Exclude::load(root).unwrap_or_else(|e| {
        skipped.push(Skipped {
            path: ".ccc/map.json".to_string(),
            reason: format!("its `exclude` could not be read, so nothing is excluded: {e:#}"),
        });
        Exclude::default()
    });
    // the build directories the walk would not enter, and the directories `exclude` names, relative to the root
    let build_dirs: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let seen = Arc::clone(&build_dirs);
    let excluded_dirs: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let left_out = Arc::clone(&excluded_dirs);
    let leave_out = exclude.clone();
    let base = root.to_path_buf();
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .parents(false)
        .git_global(false)
        .filter_entry(move |e| {
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if !is_dir {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            if SKIP_DIRS.contains(&name.as_ref()) {
                return false;
            }
            // a directory `.ccc/map.json` excludes is never entered, whatever git tracks in it
            if let Ok(rel) = e.path().strip_prefix(&base) {
                if e.depth() > 0 && leave_out.excludes(&slashed(rel)) {
                    if let Ok(mut left) = left_out.lock() {
                        left.push(rel.to_path_buf());
                    }
                    return false;
                }
            }
            if BUILD_DIRS.contains(&name.as_ref()) {
                if let (Ok(rel), Ok(mut seen)) = (e.path().strip_prefix(&base), seen.lock()) {
                    seen.push(rel.to_path_buf());
                }
                return false;
            }
            true
        })
        .build();

    for dent in walker {
        let dent = match dent {
            Ok(d) => d,
            Err(_) => continue,
        };
        if !dent.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = dent.path();
        if Language::from_path(path).is_none() {
            continue;
        }
        let rel = slashed(path.strip_prefix(root).unwrap_or(path));
        if exclude.excludes(&rel) {
            skipped.push(Skipped { path: rel, reason: EXCLUDED.to_string() });
            continue;
        }
        if let Ok(meta) = dent.metadata() {
            if meta.len() > MAX_FILE_BYTES {
                skipped.push(too_large(root, path, meta.len()));
                continue;
            }
        }
        out.push(path.to_path_buf());
    }

    let build_dirs = std::mem::take(&mut *build_dirs.lock().unwrap_or_else(|e| e.into_inner()));
    match git_files_under(root, &build_dirs) {
        Some(listed) => {
            for rel in listed {
                // what the walk leaves out anywhere else stays out here: a dot-directory, `node_modules`
                let hidden = rel.components().any(|c| {
                    let c = c.as_os_str().to_string_lossy();
                    c.starts_with('.') || SKIP_DIRS.contains(&c.as_ref())
                });
                if hidden || Language::from_path(&rel).is_none() {
                    continue;
                }
                if exclude.excludes(&slashed(&rel)) {
                    skipped.push(Skipped { path: slashed(&rel), reason: EXCLUDED.to_string() });
                    continue;
                }
                let path = root.join(&rel);
                let Ok(meta) = fs::symlink_metadata(&path) else { continue };
                if !meta.is_file() {
                    continue;
                }
                if meta.len() > MAX_FILE_BYTES {
                    skipped.push(too_large(root, &path, meta.len()));
                    continue;
                }
                out.push(path);
            }
        }
        None => skipped.extend(build_dirs.iter().map(|d| Skipped {
            path: format!("{}/", slashed(d)),
            reason: "build output: not a git repository, so skipped by name".to_string(),
        })),
    }
    let excluded_dirs = std::mem::take(&mut *excluded_dirs.lock().unwrap_or_else(|e| e.into_inner()));
    skipped.extend(
        excluded_dirs.iter().map(|d| Skipped { path: format!("{}/", slashed(d)), reason: EXCLUDED.to_string() }),
    );
    out.sort();
    out.dedup();
    skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((out, skipped))
}

fn slashed(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn too_large(root: &Path, path: &Path, len: u64) -> Skipped {
    Skipped {
        path: slashed(path.strip_prefix(root).unwrap_or(path)),
        reason: format!("{len} bytes, over the {MAX_FILE_BYTES}-byte limit"),
    }
}

// The files under `dirs` git tracks or would track - every exclude it reads applied, global ones included -
// relative to `root`. `None` when `root` is not in a git work tree, or git cannot be run.
fn git_files_under(root: &Path, dirs: &[PathBuf]) -> Option<Vec<PathBuf>> {
    if dirs.is_empty() {
        return Some(Vec::new());
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["--literal-pathspecs", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--"])
        .args(dirs)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut listed: Vec<PathBuf> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
        .collect();
    listed.sort();
    listed.dedup();
    Some(listed)
}

// Discovered files the map does not hold, and why: not UTF-8, withdrawn whole by `ccc:skip`, or not parsed
pub fn unmapped(root: &Path, files: &[PathBuf], caches: &[FileCache]) -> Vec<Skipped> {
    let mapped: BTreeSet<&Path> = caches.iter().map(|c| c.rel_path.as_path()).collect();
    files
        .iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(root).unwrap_or(p);
            if mapped.contains(rel) {
                return None;
            }
            let reason = match fs::read(p).map(String::from_utf8) {
                Err(e) => format!("unreadable: {e}"),
                Ok(Err(_)) => "not UTF-8".to_string(),
                Ok(Ok(src)) if !extract::skips_ignored() && extract::has_skip_directive(&src) => {
                    "withdrawn by `ccc:skip`".to_string()
                }
                Ok(Ok(_)) => "did not parse".to_string(),
            };
            Some(Skipped { path: slashed(rel), reason })
        })
        .collect()
}

// parse every discovered file into a `FileCache`, sorted by path
pub fn build_caches(root: &Path, files: &[PathBuf]) -> Vec<FileCache> {
    build_caches_reusing(root, files, |_| None)
}

// The caches for `files`, each that `held` still has for a file - one that
// has not changed since - taken from there rather than parsed again.
pub fn build_caches_reusing(root: &Path, files: &[PathBuf], held: impl Fn(&PathBuf) -> Option<FileCache>) -> Vec<FileCache> {
    let mut caches = Vec::with_capacity(files.len());
    let mut fresh = Vec::new();
    for f in files {
        match held(f) {
            Some(mut c) => {
                // named afresh below, against whatever else is here now
                c.cache_name = naming::cache_name(&c.rel_path);
                caches.push(c);
            }
            None => fresh.push(f.clone()),
        }
    }
    caches.extend(parse_all(root, &fresh));
    caches.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    disambiguate_cache_names(&mut caches);
    caches
}

// the main thread's default - `visit` recurses once per syntax tree level
const PARSE_STACK_BYTES: usize = 8 << 20;

// every file parses on its own, so spread them over all cores; workers pull the
// next file off a shared counter so one large file never stalls a whole batch
fn parse_all(root: &Path, files: &[PathBuf]) -> Vec<FileCache> {
    let workers = thread::available_parallelism().map_or(1, |n| n.get()).min(files.len());
    // the largest first, so the file that takes longest starts at once rather than finishing last
    let mut files: Vec<&PathBuf> = files.iter().collect();
    files.sort_by_cached_key(|f| std::cmp::Reverse(fs::metadata(f).map_or(0, |m| m.len())));
    let next = AtomicUsize::new(0);
    let drain = || {
        let mut out = Vec::new();
        while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            out.extend(build_one(root, path));
        }
        out
    };
    thread::scope(|s| {
        // the calling thread drains too, so a helper that fails to spawn costs speed, not files
        let helpers: Vec<_> = (1..workers)
            .filter_map(|_| {
                thread::Builder::new()
                    .stack_size(PARSE_STACK_BYTES)
                    .spawn_scoped(s, drain)
                    .ok()
            })
            .collect();
        let mut caches = drain();
        for h in helpers {
            caches.extend(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        caches
    })
}

// fixes bug where cache_name wasnt unique oops
fn disambiguate_cache_names(caches: &mut [FileCache]) {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for c in caches.iter() {
        *counts.entry(c.cache_name.as_str()).or_default() += 1;
    }
    let collisions: BTreeSet<String> = counts
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(name, _)| name.to_string())
        .collect();
    for c in caches.iter_mut() {
        if collisions.contains(&c.cache_name) {
            c.cache_name = naming::cache_name_disambiguated(&c.rel_path);
        }
    }
}

fn build_one(root: &Path, path: &Path) -> Option<FileCache> {
    Language::from_path(path)?;
    let src = fs::read_to_string(path).ok()?;
    read_one(path.strip_prefix(root).unwrap_or(path), &src)
}

// one file's text parsed into a `FileCache` - read from disk, or a text not
// written yet; none for a file in no language ccc reads, or one that will not parse
pub fn read_one(rel: &Path, src: &str) -> Option<FileCache> {
    let lang = Language::from_path(rel)?;
    // read back when an earlier run already parsed this exact text
    let ex = match parse_cache::active() {
        Some(kept) => kept.extract(lang, src)?,
        None => extract::extract(lang, src)?,
    };
    let rel = rel.to_path_buf();
    Some(FileCache {
        cache_name: naming::cache_name(&rel),
        display_name: naming::display_name(&rel),
        rel_path: rel,
        language: lang,
        lines: src.lines().count(),
        consts: ex.consts,
        funcs: ex.funcs,
        refs: ex.refs,
        notes: ex.notes,
        calls: ex.calls,
        uses: ex.uses,
        imports: ex.imports,
        types: ex.types,
        modules: ex.modules,
        withdrawn: ex.withdrawn,
        constructs: ex.constructs,
        labels: ex.labels,
        supers: ex.supers,
    })
}

// Discovered files `ccc:skip` withdrew whole, as paths relative to `root`.
// They are missing from `caches` like a file that would not parse, so the directive tells the two apart.
pub fn withdrawn_files(root: &Path, files: &[PathBuf], caches: &[FileCache]) -> Vec<String> {
    // under `--ignore-skip` the directive withdraws nothing, so a missing file
    // is one that would not parse
    if extract::skips_ignored() {
        return Vec::new();
    }
    let mapped: BTreeSet<&Path> = caches.iter().map(|c| c.rel_path.as_path()).collect();
    files
        .iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(root).unwrap_or(p);
            if mapped.contains(rel) {
                return None;
            }
            let src = fs::read_to_string(p).ok()?;
            extract::has_skip_directive(&src)
                .then(|| rel.to_string_lossy().replace('\\', "/"))
        })
        .collect()
}

// the whole cache as `name -> markdown`, which is what gets written, compared
// against, or encoded - never re-derived from whatever is on disk
pub fn render_all(root: &Path, caches: &[FileCache], ts: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for c in caches {
        map.insert(c.cache_name.clone(), render::render_file(c, ts));
    }
    map.insert("CCC.md".to_string(), render::render_index(root, caches, ts));
    map
}

// Parse `root` into the map, writing the markdown only when `out` names somewhere to put it.
// Every other command builds this map in memory and never reads the files, so writing is a choice.
pub fn scan(root: &Path, out: Option<&Path>) -> Result<ScanReport> {
    let (files, mut skipped) = discover(root)?;
    let caches = build_caches(root, &files);
    skipped.extend(unmapped(root, &files, &caches));
    skipped.sort_by(|a, b| a.path.cmp(&b.path));

    let (out_dir, rendered) = match out {
        Some(dir) => {
            let ts = render::now_ts();
            let rendered = render_all(root, &caches, &ts);
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            clear_generated(dir)?;
            crate::tokenize::clear(dir)?;
            for (name, content) in &rendered {
                let path = dir.join(name);
                fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
            }
            (Some(dir.to_path_buf()), rendered)
        }
        // rendering is only ever done to be written, so without a destination
        // it is not done at all
        None => (None, BTreeMap::new()),
    };

    let mut totals = Counts::default();
    for c in &caches {
        totals.add(c.counts());
    }
    Ok(ScanReport {
        files: caches.len(),
        totals,
        rendered,
        out_dir,
        skipped,
    })
}

fn clear_generated(ccc: &Path) -> Result<()> {
    for entry in fs::read_dir(ccc)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && path.extension().map(|e| e == "md").unwrap_or(false) {
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ccc-scan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).expect("mkdir");
        fs::write(dir.join("src/lib.rs"), "pub fn charge(c: u64) -> u64 { c }\n").expect("write");
        dir
    }

    fn md_names(dir: &Path) -> BTreeSet<String> {
        fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.ends_with(".md"))
                    .collect()
            })
            .unwrap_or_default()
    }

    // The map is the product; the markdown is a copy of it somebody asked for.
    // A scan that writes nothing leaves the tree as it found it - no empty `.ccc`, no directory at all.
    #[test]
    fn a_scan_without_a_destination_writes_nothing() {
        let dir = fixture("memory");
        let report = scan(&dir, None).expect("scan");
        assert_eq!(report.files, 1);
        assert_eq!(report.totals.funcs, 1);
        assert!(report.out_dir.is_none());
        assert!(!dir.join(".ccc").exists(), "a bare scan created .ccc");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_destination_gets_the_markdown() {
        let dir = fixture("written");
        for out in [dir.join(".ccc"), dir.join("docs/map")] {
            let report = scan(&dir, Some(&out)).expect("scan");
            assert_eq!(report.out_dir.as_deref(), Some(out.as_path()));
            let names = md_names(&out);
            assert!(names.contains("CCC.md"), "{names:?}");
            assert!(names.contains("src-lib.rs.md"), "{names:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // rewriting a destination clears what a previous scan left, so a deleted
    // source file does not linger as a cache entry nothing maps to
    #[test]
    fn rewriting_a_destination_clears_the_last_one() {
        let dir = fixture("stale");
        let out = dir.join(".ccc");
        fs::write(dir.join("src/gone.rs"), "pub fn gone() {}\n").expect("write");
        scan(&dir, Some(&out)).expect("scan");
        assert!(md_names(&out).contains("src-gone.rs.md"));

        fs::remove_file(dir.join("src/gone.rs")).expect("rm");
        scan(&dir, Some(&out)).expect("scan");
        assert!(!md_names(&out).contains("src-gone.rs.md"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn mapped(dir: &Path) -> BTreeSet<String> {
        collect_files(dir)
            .expect("collect")
            .iter()
            .map(|p| slashed(p.strip_prefix(dir).unwrap()))
            .collect()
    }

    // In git, a directory named like build output is read for what git tracks or would track in it: a source
    // package called `build`, a vendored file checked in. What git ignores stays out, and is no skip.
    #[test]
    fn git_decides_what_a_build_directory_holds() {
        let dir = fixture("git-build");
        fs::create_dir_all(dir.join("internal/build")).unwrap();
        fs::write(dir.join("internal/build/plan.go"), "package build\nfunc Plan() {}\n").unwrap();
        fs::create_dir_all(dir.join("vendor/lib")).unwrap();
        fs::write(dir.join("vendor/lib/lib.go"), "package lib\nfunc Lib() {}\n").unwrap();
        fs::create_dir_all(dir.join("target/debug")).unwrap();
        fs::write(dir.join("target/debug/gen.rs"), "pub fn generated() {}\n").unwrap();
        fs::create_dir_all(dir.join("vendor/lib/node_modules/x")).unwrap();
        fs::write(dir.join("vendor/lib/node_modules/x/x.js"), "function x() {}\n").unwrap();
        fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["add", "src", "vendor/lib/lib.go", ".gitignore"]);

        let report = scan(&dir, None).expect("scan");
        let files = mapped(&dir);
        let want: BTreeSet<String> =
            ["internal/build/plan.go", "src/lib.rs", "vendor/lib/lib.go"].iter().map(|s| s.to_string()).collect();
        assert_eq!(files, want, "tracked and untracked-but-not-ignored, never ignored or node_modules");
        assert_eq!(report.files, 3);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        let _ = fs::remove_dir_all(&dir);
    }

    // Outside git nothing says what a build directory holds, so it is skipped by name - and listed, as is a
    // file too large to parse and one that is not UTF-8
    #[test]
    fn what_the_scan_passes_over_is_listed() {
        let dir = fixture("skips");
        fs::create_dir_all(dir.join("dist")).unwrap();
        fs::write(dir.join("dist/app.js"), "function app() {}\n").unwrap();
        fs::write(dir.join("src/big.rs"), "a".repeat(MAX_FILE_BYTES as usize + 1)).unwrap();
        fs::write(dir.join("src/latin1.rs"), b"pub fn caf\xe9() {}\n").unwrap();

        let report = scan(&dir, None).expect("scan");
        let skipped: Vec<(&str, &str)> =
            report.skipped.iter().map(|s| (s.path.as_str(), s.reason.split(':').next().unwrap())).collect();
        assert_eq!(
            skipped,
            vec![
                ("dist/", "build output"),
                ("src/big.rs", &*format!("{} bytes, over the {MAX_FILE_BYTES}-byte limit", MAX_FILE_BYTES + 1)),
                ("src/latin1.rs", "not UTF-8"),
            ]
        );
        assert_eq!(report.files, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    // What `.ccc/map.json` excludes stays out of the map though git tracks it: a directory is never entered,
    // a file matching a glob is passed over, and both are listed as left out on purpose
    #[test]
    fn what_map_json_excludes_stays_out_though_git_tracks_it() {
        let dir = fixture("exclude");
        fs::create_dir_all(dir.join("scripts/ci")).unwrap();
        fs::write(dir.join("scripts/ci/release.py"), "def release():\n    pass\n").unwrap();
        fs::write(dir.join("src/api.gen.rs"), "pub fn generated() {}\n").unwrap();
        fs::create_dir_all(dir.join(".ccc")).unwrap();
        fs::write(dir.join(".ccc/map.json"), r#"{ "exclude": ["scripts", "**/*.gen.rs"] }"#).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["add", "."]);

        let report = scan(&dir, None).expect("scan");
        let want: BTreeSet<String> = ["src/lib.rs"].iter().map(|s| s.to_string()).collect();
        assert_eq!(mapped(&dir), want);
        let skipped: Vec<(&str, &str)> = report.skipped.iter().map(|s| (s.path.as_str(), s.reason.as_str())).collect();
        assert_eq!(skipped, vec![("scripts/", EXCLUDED), ("src/api.gen.rs", EXCLUDED)]);
        assert_eq!(report.files, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
