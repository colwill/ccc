use crate::contracts::ContractIndex;
use crate::model::{FileCache, Counts};
use crate::{audit, deps, insights, render, sast, scan};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

mod fragments;
mod http;
mod lookup;
mod manifests;
mod markdown;
mod mcp;
mod queries;
mod reports;
mod tools;
mod watch;
#[cfg(test)]
mod tests;

use self::fragments::*;
use self::http::*;
use self::lookup::*;
use self::manifests::*;
use self::markdown::*;
use self::mcp::*;
use self::queries::*;
use self::reports::*;
use self::tools::*;
use self::watch::*;

const MCP_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const MCP_LATEST: &str = "2025-06-18";

const FIND_CAP: usize = 200;
const REFS_CAP: usize = 500;
const EDGE_SYMBOL_CAP: usize = 20;

pub struct ServeOptions {
    pub addr: String,
    pub port: u16,
    pub watch: Option<std::time::Duration>,
    // serve the human-facing visualiser at `/vis` alongside the agent endpoints
    pub html: bool,
    // open the architecture visualiser on start
    pub vis: bool,
    // what the `search` tool may reach - the agents plugin checks and keeps to it
    pub search: SearchFlags,
    // the flags ccc took, handed to every plugin this server starts
    pub globals: ccc_plugin::Globals,
}

// `--search-mode`, `--search-url` and `--search-endpoint` as given
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SearchFlags {
    pub mode: String,
    pub urls: Vec<String>,
    pub endpoints: Vec<String>,
}

impl SearchFlags {
    // any rule set on purpose - `none` is what the mode is when it is not
    pub fn given(&self) -> bool {
        !matches!(self.mode.trim(), "" | "none") || !self.urls.is_empty() || !self.endpoints.is_empty()
    }
}

impl Default for ServeOptions {
    fn default() -> Self {
        ServeOptions {
            addr: "127.0.0.1".into(),
            port: 6767,
            watch: Some(std::time::Duration::from_secs(2)),
            html: true,
            vis: false,
            search: Default::default(),
            globals: Default::default(),
        }
    }
}

// how long a plugin may take over one call - a first `hello` reads the project
#[cfg(not(test))]
const PLUGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

// The plugins this server calls, greeted with the project it serves. A test holds them in
// process and finds no program, so it sees exactly the plugins it was built with.
fn hosted(root: &Path, opts: &ServeOptions) -> Arc<ccc_plugin::Hosted> {
    let hello = json!({
        "root": root,
        "globals": opts.globals,
        "search": opts.search,
        "html": opts.html,
        "watch_secs": opts.watch.map(|d| d.as_secs()),
    });
    #[cfg(test)]
    {
        let h = ccc_plugin::Hosted::held_only(hello);
        let _ = h.hold("edit", ccc_edit::extension::handler());
        let _ = h.hold("agents", ccc_agents::extension::handler());
        // no transcripts read behind a test's back
        let _ = h.hold("vis", ccc_vis::extension::handler(false));
        Arc::new(h)
    }
    #[cfg(not(test))]
    Arc::new(ccc_plugin::Hosted::new(&ccc_plugin::host_version(env!("CARGO_PKG_VERSION")), PLUGIN_TIMEOUT, hello))
}

struct MapState {
    root: PathBuf,
    root_label: String,
    ts: String,
    caches: Vec<FileCache>,
    // files `ccc:skip` withdrew whole: discovered, deliberately not mapped
    withdrawn: Vec<String>,
    // the rpcs the schemas declare and the code tied to them; rebuilt with `caches`
    contracts: ContractIndex,
    externals: Vec<ExternalDep>,
    facade: Option<String>,
    watch_secs: Option<u64>,
    html: bool,
    // the plugins this server calls - edit, vis, replay, agents - each greeted with this project
    ext: Arc<ccc_plugin::Hosted>,
    origin: String,
    analysis: Mutex<Option<Analysis>>,
    // held while the map is read again - see `rescan`
    rescanning: Arc<Mutex<()>>,
    // each mapped file's mtime and size when it was read, so one unchanged is not parsed again
    stamps: Mutex<Fingerprint>,
    // the advisory answer for this map generation; asking osv is a network round trip
    audit: Mutex<Option<(String, audit::AuditReport)>>,
    // security findings for this generation, keyed also by whether tests were included
    sast: Mutex<Option<(String, bool, sast::SastReport)>>,
    // the dependency delta per base ref for this generation
    deps: Mutex<DepsCache>,
    // counts the maps read - `ts` has one-second resolution - so a plugin with a map of its own knows when it is behind
    gen: u64,
}

type DepsCache = (String, BTreeMap<String, (String, Arc<deps::DepsReport>)>);

struct Analysis {
    // the map generation this was computed from
    ts: String,
    base: Option<String>,
    report: Arc<Value>,
}

impl MapState {
    fn build(root: &Path) -> Result<MapState> {
        let files = scan::collect_files(root)?;
        // stamped before they are read, so a write meanwhile is read again
        let stamps = stamps_of(&files);
        let caches = scan::build_caches(root, &files);
        let withdrawn = scan::withdrawn_files(root, &files, &caches);
        let root_label = root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(".")
            .to_string();
        Ok(MapState {
            root: root.to_path_buf(),
            root_label,
            ts: render::now_ts(),
            contracts: ContractIndex::for_root(root, &caches),
            caches,
            withdrawn,
            externals: manifest_deps(root),
            facade: cargo_package_name(root),
            watch_secs: None,
            html: true,
            ext: hosted(root, &ServeOptions::default()),
            // `--port 0` picks one at runtime
            origin: {
                let d = ServeOptions::default();
                format!("http://{}:{}", d.addr, d.port)
            },
            analysis: Mutex::new(None),
            rescanning: Default::default(),
            stamps: Mutex::new(stamps),
            audit: Mutex::new(None),
            sast: Mutex::new(None),
            deps: Mutex::new((String::new(), BTreeMap::new())),
            gen: 0,
        })
    }

    // resolving lockfiles is cheap, asking osv is not - hold the answer for this generation
    fn audit_report(&self, offline: bool) -> audit::AuditReport {
        let mut slot = self.audit.lock().expect("audit lock poisoned");
        if let Some((ts, cached)) = slot.as_ref() {
            // a cached resolution still serves an offline caller even if osv was unreachable
            if ts == &self.ts && (offline || cached.assessed) {
                return cached.clone();
            }
        }
        let mut report = audit::resolve(&self.root);
        if !offline {
            audit::assess(&mut report);
        }
        audit::locate(&self.root, &mut report);
        *slot = Some((self.ts.clone(), report.clone()));
        report
    }

    // What this branch did to the dependency tree
    fn deps_report(&self, base: Option<&str>) -> Result<(String, Arc<deps::DepsReport>), String> {
        let key = base.unwrap_or_default().to_string();
        let mut slot = self.deps.lock().unwrap_or_else(|p| p.into_inner());
        if slot.0 != self.ts {
            *slot = (self.ts.clone(), BTreeMap::new());
        }
        if let Some((label, hit)) = slot.1.get(&key) {
            return Ok((label.clone(), Arc::clone(hit)));
        }
        // the server watches a working tree, so uncommitted edits count
        let (label, report) = crate::changes::deps_report(&self.root, base, true)
            .map_err(|e| format!("{e:#}"))?;
        let report = Arc::new(report);
        slot.1.insert(key, (label.clone(), Arc::clone(&report)));
        Ok((label, report))
    }

    // re-parsing every file is not free, so hold the answer for this generation
    fn sast_report(&self, include_tests: bool) -> sast::SastReport {
        let mut slot = self.sast.lock().expect("sast lock poisoned");
        if let Some((ts, tests, cached)) = slot.as_ref() {
            if ts == &self.ts && *tests == include_tests {
                return cached.clone();
            }
        }
        let report = sast::analyse(&self.root, include_tests);
        *slot = Some((self.ts.clone(), include_tests, report.clone()));
        report
    }

    fn external_named(&self, want: &str) -> Option<&ExternalDep> {
        let norm = |s: &str| s.replace('-', "_").to_ascii_lowercase();
        let want = norm(want);
        self.externals.iter().find(|d| norm(&d.name) == want)
    }

    // `ts` alone would do it, but it has one-second resolution - two rescans
    // inside the same second would otherwise serve a stale analysis.
    fn invalidate(&self) {
        if let Ok(mut slot) = self.analysis.lock() {
            *slot = None;
        }
    }

    // The insights analysis for this map, computed at most once per
    // (generation, base). `base` is the git ref the change set diffs against.
    fn analysis(&self, base: Option<&str>) -> Arc<Value> {
        let want = base.map(str::to_string);
        let mut slot = match self.analysis.lock() {
            Ok(s) => s,
            // a panic in another thread must not take the endpoint down; just
            // pay for a fresh pass
            Err(p) => p.into_inner(),
        };
        if let Some(a) = slot.as_ref() {
            if a.ts == self.ts && a.base == want {
                return Arc::clone(&a.report);
            }
        }
        let report = Arc::new(insights::insights(
            &self.caches,
            &self.root,
            &self.root_label,
            &self.ts,
            base,
        ));
        *slot = Some(Analysis {
            ts: self.ts.clone(),
            base: want,
            report: Arc::clone(&report),
        });
        report
    }

    fn path_of(&self, cache: &FileCache) -> String {
        cache.rel_path.to_string_lossy().replace('\\', "/")
    }

    // find a file by relative path, cache name, or unique path suffix
    fn find_file(&self, key: &str) -> Result<&FileCache, String> {
        let norm = key.trim().trim_start_matches("./");
        if let Some(c) = self
            .caches
            .iter()
            .find(|c| self.path_of(c) == norm || c.cache_name == norm)
        {
            return Ok(c);
        }
        let matches: Vec<&FileCache> = self
            .caches
            .iter()
            .filter(|c| self.path_of(c).ends_with(norm))
            .collect();
        match matches.len() {
            1 => Ok(matches[0]),
            0 => {
                if let Some(w) = self.withdrawn.iter().find(|w| w.as_str() == norm || w.ends_with(norm)) {
                    return Err(format!(
                        "`{w}` is withdrawn from the map by `ccc:skip`, so the map holds \
                         nothing for it - read the source directly"
                    ));
                }
                let mut close: Vec<String> = self
                    .caches
                    .iter()
                    .map(|c| self.path_of(c))
                    .filter(|p| {
                        let n = norm.to_ascii_lowercase();
                        p.to_ascii_lowercase().contains(&n)
                    })
                    .take(10)
                    .collect();
                close.sort();
                if close.is_empty() {
                    Err(format!("no file matching '{key}' in the map"))
                } else {
                    Err(format!(
                        "no file matching '{key}'; close: {}",
                        close.join(", ")
                    ))
                }
            }
            _ => Err(format!(
                "'{key}' is ambiguous: {}",
                matches
                    .iter()
                    .map(|c| self.path_of(c))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    // symbol name -> indexes of files defining it (as a function)
    fn def_files(&self) -> BTreeMap<&str, BTreeSet<usize>> {
        let mut out: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
        for (i, c) in self.caches.iter().enumerate() {
            for f in &c.funcs {
                out.entry(f.name.as_str()).or_default().insert(i);
            }
        }
        out
    }
}

fn browser_origin(addr: &std::net::SocketAddr) -> String {
    let port = addr.port();
    match addr.ip() {
        ip if ip.is_unspecified() => format!("http://127.0.0.1:{port}"),
        std::net::IpAddr::V6(ip) => format!("http://[{ip}]:{port}"),
        ip => format!("http://{ip}:{port}"),
    }
}

use crate::platform::open_in_browser;

// what `--vis` opens the visualiser with - tests must never launch a real browser
fn launcher() -> fn(&str) -> Result<(), String> {
    if cfg!(test) {
        |_| Err("not opened - tests never launch a browser".into())
    } else {
        open_in_browser
    }
}

// start the server and block
pub fn serve(root: &Path, opts: &ServeOptions) -> Result<()> {
    let state = Arc::new(RwLock::new(MapState::build(root)?));
    {
        let mut map = state.write().expect("map lock poisoned");
        map.watch_secs = opts.watch.map(|d| d.as_secs());
        map.html = opts.html;
        map.ext = hosted(root, opts);
        if map.caches.is_empty() {
            eprintln!("warning: no supported source files under {}", root.display());
        }
    }
    // the agents plugin checks the search rules - one that does not parse stops this server
    // before it takes the project over from one already serving it
    let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
    let agents = ext.greeting("agents");
    if let Err(ccc_plugin::Fault { status: 400, message }) = &agents {
        anyhow::bail!("{message}");
    }

    // one instance serves a project: any other still serving it goes, so
    // every agent's edits land on the one the visualiser watches
    let stopped = crate::instance::take_over(root);
    if !stopped.is_empty() {
        let pids: Vec<String> = stopped.iter().map(u32::to_string).collect();
        println!("stopped {} other ccc instance(s) serving this project (pid {})", stopped.len(), pids.join(", "));
    }
    let bind = format!("{}:{}", opts.addr, opts.port);
    let server = tiny_http::Server::http(&bind)
        .map_err(|e| anyhow::anyhow!("binding {bind}: {e}"))?;
    let addr = server.server_addr();
    {
        let mut map = state.write().expect("map lock poisoned");
        map.origin = match addr.clone().to_ip() {
            Some(ip) => browser_origin(&ip),
            None => format!("http://{}:{}", opts.addr, opts.port),
        };
    }
    {
        let map = state.read().expect("map lock poisoned");
        println!(
            "ccc run: {} files mapped from {}",
            map.caches.len(),
            root.display()
        );
    }
    println!("listening on http://{addr}  (MCP endpoint: http://{addr}/mcp)");
    println!("endpoints: {}", ENDPOINTS.join(" | "));
    match agents {
        Ok(g) => println!("search: {}", g["search"].as_str().unwrap_or("on")),
        Err(f) if f.status != 404 => println!("search, violations, pr_summary: off - {f}"),
        Err(_) if opts.search.given() => {
            println!("search: off - --search-* takes the agents plugin, which is not added here (`ccc add agents`)")
        }
        Err(_) => println!("search, violations, pr_summary: off - `ccc add agents` adds them"),
    }
    match ext.greeting("edit") {
        Ok(_) => println!("edit tools: on - ccc is the only writer"),
        Err(f) if f.status != 404 => println!("edit tools: off - {f}"),
        Err(_) => println!("edit tools: off - `ccc add edit` adds them"),
    }
    // the visualiser is the vis plugin's - greeted now, so it has read the project before a page asks
    let vis = ext.greeting("vis");
    match &vis {
        Ok(_) if opts.vis => {
            let url = format!("{}/vis", state.read().expect("map lock poisoned").origin);
            println!("visualiser: {url}");
            if let Err(e) = launcher()(&url) {
                println!("  (could not open a browser: {e})");
            }
        }
        Ok(_) if opts.html => println!("visualiser: http://{addr}/vis"),
        Ok(_) => println!("visualiser: page off (--no-html) - its data still answers at /vis.json"),
        Err(f) if f.status != 404 => println!("visualiser: off - {f}"),
        Err(_) => println!("visualiser: off - `ccc add vis` adds it, and `ccc add replay` its replays"),
    }
    println!("dependency delta: http://{addr}/deps.json[?base=<ref>]");
    match opts.watch {
        Some(interval) => {
            println!("watching for changes every {}s", interval.as_secs().max(1));
            spawn_watcher(Arc::clone(&state), root.to_path_buf(), interval, false);
        }
        None => {
            println!("watching disabled - POST /refresh after editing source");
            // the visualiser shows each change as it lands, whoever made it
            if opts.html && vis.is_ok() {
                println!("  (while a visualiser is open, its changes are watched for every 2s)");
                spawn_watcher(Arc::clone(&state), root.to_path_buf(), std::time::Duration::from_secs(2), true);
            }
        }
    }

    let server = Arc::new(server);
    let mut workers = Vec::new();
    for _ in 0..4 {
        let server = Arc::clone(&server);
        let state = Arc::clone(&state);
        workers.push(std::thread::spawn(move || loop {
            let request = match server.recv() {
                Ok(r) => r,
                Err(_) => return,
            };
            handle_request(&state, request);
        }));
    }
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}
