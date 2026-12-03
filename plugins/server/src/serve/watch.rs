use super::*;

// A map read afresh from disk, everything in it worked out before any lock
// on the map is taken.
pub(super) struct Fresh {
    stamps: Fingerprint,
    caches: Vec<FileCache>,
    withdrawn: Vec<String>,
    contracts: ContractIndex,
    externals: Vec<ExternalDep>,
    facade: Option<String>,
}

impl Fresh {
    pub(super) fn of(root: &Path, stamps: Fingerprint, caches: Vec<FileCache>) -> Fresh {
        let files: Vec<PathBuf> = stamps.keys().cloned().collect();
        Fresh {
            stamps,
            withdrawn: scan::withdrawn_files(root, &files, &caches),
            contracts: ContractIndex::for_root(root, &caches),
            externals: manifest_deps(root),
            facade: cargo_package_name(root),
            caches,
        }
    }
}

impl MapState {
    // a map read afresh from disk put in place of this one - see `swap_in`
    fn swap(&mut self, fresh: Fresh) {
        *self.stamps.get_mut().unwrap_or_else(|p| p.into_inner()) = fresh.stamps;
        self.caches = fresh.caches;
        self.withdrawn = fresh.withdrawn;
        self.contracts = fresh.contracts;
        self.externals = fresh.externals;
        self.facade = fresh.facade;
        self.ts = render::now_ts();
        self.gen += 1;
        self.invalidate();
    }
}

// The project read again and put in place of the map; readers wait only on the swap, not the parse.
// One rescan at a time, so an older read never lands after a newer one.
pub(super) fn rescan(state: &RwLock<MapState>) -> Result<(usize, usize, String)> {
    let (root, one) = {
        let map = state.read().expect("map lock poisoned");
        (map.root.clone(), Arc::clone(&map.rescanning))
    };
    let _one = one.lock().unwrap_or_else(|p| p.into_inner());
    let now = fingerprint(&root)?;
    let caches = reparse(state, &root, &now);
    Ok(swap_in(state, Fresh::of(&root, now, caches)))
}

// The project's files parsed, each unchanged since the map read it taken
// from the map - an edit's rescan parses what it wrote, not the project.
fn reparse(state: &RwLock<MapState>, root: &Path, now: &Fingerprint) -> Vec<FileCache> {
    let files: Vec<PathBuf> = now.keys().cloned().collect();
    let map = state.read().expect("map lock poisoned");
    let was = map.stamps.lock().unwrap_or_else(|p| p.into_inner());
    let held: std::collections::HashMap<&Path, &FileCache> = map.caches.iter().map(|c| (c.rel_path.as_path(), c)).collect();
    scan::build_caches_reusing(root, &files, |f| {
        let same = was.get(f).is_some_and(|s| now.get(f) == Some(s));
        let c = held.get(f.strip_prefix(root).ok()?)?;
        same.then(|| (*c).clone())
    })
}

// A fresh map in place of the one held, the write lock taken only for the
// swap. The files before and after, and the generation it made.
pub(super) fn swap_in(state: &RwLock<MapState>, fresh: Fresh) -> (usize, usize, String) {
    let (done, ext, gen) = {
        let mut map = state.write().expect("map lock poisoned");
        let before = map.caches.len();
        map.swap(fresh);
        ((before, map.caches.len(), map.ts.clone()), Arc::clone(&map.ext), map.gen)
    };
    // a plugin that reads a map of its own reads it again - the visualiser's timeline finds
    // what changed by hand as it does
    ext.notify_all("rescanned", json!({ "gen": gen }));
    done
}

// comps every mapped file with its mtime (unix nanos) and size.
pub(super) type Fingerprint = BTreeMap<PathBuf, (u128, u64)>;

fn fingerprint(root: &Path) -> Result<Fingerprint> {
    Ok(stamps_of(&scan::collect_files(root)?))
}

pub(super) fn stamps_of(files: &[PathBuf]) -> Fingerprint {
    files.iter().filter_map(|f| std::fs::metadata(f).ok().map(|md| (f.clone(), stamp(&md)))).collect()
}

// a file's mtime (unix nanos) and size - it changed when either did
pub(super) fn stamp(md: &std::fs::Metadata) -> (u128, u64) {
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (mtime, md.len())
}

fn fingerprint_delta(a: &Fingerprint, b: &Fingerprint) -> usize {
    let changed = a
        .iter()
        .filter(|(path, meta)| b.get(*path) != Some(meta))
        .count();
    let added = b.keys().filter(|p| !a.contains_key(*p)).count();
    changed + added
}

// the project read again if anything in it moved since the map read it
pub(super) fn check_and_rebuild(state: &RwLock<MapState>, root: &Path) -> Result<Option<(Fingerprint, Vec<FileCache>, usize)>> {
    let now = fingerprint(root)?;
    let delta = {
        let map = state.read().expect("map lock poisoned");
        let was = map.stamps.lock().unwrap_or_else(|p| p.into_inner());
        if now == *was {
            return Ok(None);
        }
        fingerprint_delta(&was, &now)
    };
    let caches = reparse(state, root, &now);
    Ok(Some((now, caches, delta)))
}

// `while_open` watches only while a visualiser is open - one that shows
// changes as they land, whoever makes them
pub(super) fn spawn_watcher(state: Arc<RwLock<MapState>>, root: PathBuf, interval: std::time::Duration, while_open: bool) {
    std::thread::spawn(move || {
        let mut warned = false;
        loop {
            std::thread::sleep(interval);
            if while_open && !vis_open(&state) {
                continue;
            }
            let one = Arc::clone(&state.read().expect("map lock poisoned").rescanning);
            let _one = one.lock().unwrap_or_else(|p| p.into_inner());
            match check_and_rebuild(&state, &root) {
                Ok(Some((fp, caches, delta))) => {
                    let n = caches.len();
                    let (_, _, ts) = swap_in(&state, Fresh::of(&root, fp, caches));
                    warned = false;
                    println!("map refreshed: {n} files ({delta} changed) at {ts}");
                }
                Ok(None) => {}
                Err(e) => {
                    // transient FS trouble; keep watching, complain once
                    if !warned {
                        eprintln!("watcher: {e:#} (will keep polling)");
                        warned = true;
                    }
                }
            }
        }
    });
}

// has a visualiser asked for the timeline lately - the vis plugin knows
fn vis_open(state: &RwLock<MapState>) -> bool {
    let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
    ext.call("vis", "open", json!({})).is_ok_and(|v| v["open"].as_bool().unwrap_or(false))
}
