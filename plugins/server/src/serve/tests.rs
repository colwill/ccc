use super::*;
use std::fs;

mod analysis;
mod edits;
mod files;
mod protocol;
mod steps;
mod symbols;

fn fixture() -> MapState {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "ccc-serve-test-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("api")).unwrap();
    fs::create_dir_all(dir.join("lib")).unwrap();
    fs::write(
        dir.join("lib/money.rs"),
        "pub const MAX: u64 = 9;\n\
         pub enum Mode { Fast, Slow }\n\
         // Charge an amount.\npub fn charge(c: u64) -> u64 { c }\n\
         // TODO: support currencies\npub fn refund(c: u64) -> u64 { c }\n",
    )
    .unwrap();
    fs::write(
        dir.join("api/main.rs"),
        "fn handle() -> u64 { money::charge(1) + helper() }\nfn helper() -> u64 { 2 }\n\
         fn cap() -> u64 { money::MAX }\n\
         fn pick() -> u64 { let _m = money::Mode::Fast; 0 }\n",
    )
    .unwrap();
    let state = MapState::build(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);
    state
}

// The shapes the fixture above has nothing to say about: imports, a name
// shared by two owners, type definitions, and a manifest.
fn fixture_imports() -> MapState {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "ccc-serve-imports-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n\n\
         [dependencies]\n\
         serde = { version = \"1.0\", features = [\"derive\"] }\n\
         globset = \"0.4\"\n\n\
         [dependencies.tree-sitter]\n\
         version = \"0.25\"\n\n\
         [dev-dependencies]\n\
         tempfile = \"3\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/store.rs"),
        "use serde::Serialize;\n\
         use globset::{Glob, GlobSet};\n\
         pub struct Basket { pub id: u64 }\n\
         impl Basket {\n    pub fn new(id: u64) -> Basket { Basket { id } }\n}\n\
         pub fn matcher() -> u64 { 1 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/api.rs"),
        "use crate::store::Basket;\n\
         pub struct Cart { pub items: u64 }\n\
         impl Cart {\n    pub fn new() -> Cart { Cart { items: 0 } }\n}\n\
         pub fn open() -> u64 { 0 }\n",
    )
    .unwrap();
    let state = MapState::build(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);
    state
}

// A crate root: the file that declares the module graph and publishes the
// API, and defines nothing itself.
fn fixture_crate() -> MapState {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ccc-serve-crate-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "//! shop\n\
         pub mod store;\n\
         pub mod api;\n\
         pub use store::{checkout, Basket};\n\
         pub use api::*;\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/store.rs"),
        "pub struct Basket { pub id: u64 }\n\
         pub fn checkout(b: u64) -> u64 { b }\n\
         pub fn tally(n: u64) -> u64 { n }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/api.rs"),
        "use crate::store::Basket;\n\
         pub fn open() -> u64 { 0 }\n",
    )
    .unwrap();
    let state = MapState::build(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);
    state
}

// `index` as a caller gets it with no paging arguments
fn idx_md(v: &Value) -> String {
    md_index(v, &Page::from(&json!({}), INDEX_DEFAULT_ROWS))
}

fn json_of(r: &Reply) -> &Value {
    match &r.body {
        ReplyBody::Json(v) => v,
        _ => panic!("expected a JSON body"),
    }
}

fn html_of(r: &Reply) -> &str {
    match &r.body {
        ReplyBody::Html(s) => s,
        _ => panic!("expected an HTML body"),
    }
}

// a project on disk the edit tools can write to - removed on drop
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str, files: &[(&str, &str)]) -> (Scratch, RwLock<MapState>) {
    let dir = std::env::temp_dir().join(format!("ccc-serve-edit-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let state = RwLock::new(MapState::build(&dir).unwrap());
    (Scratch(dir), state)
}

fn tool(state: &RwLock<MapState>, name: &str, mut args: Value) -> (bool, String) {
    // a staging call must say why - a test that is not about that says it for its call
    if ccc_edit::extension::STAGING.contains(&name) && args.get("intent").is_none() {
        args["intent"] = json!(format!("test {name}"));
    }
    let v = mcp_handle(
        state,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": args}}),
    )
    .unwrap();
    (
        v["result"]["isError"].as_bool().unwrap_or(false),
        v["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(),
    )
}

// the id that follows `marker` in an answer - a handle or a changeset
fn id_after(text: &str, marker: &str) -> String {
    let at = text.find(marker).unwrap_or_else(|| panic!("no `{marker}` in:\n{text}")) + marker.len();
    text[at..].split('`').next().unwrap().to_string()
}

fn read(dir: &Scratch, path: &str) -> String {
    fs::read_to_string(dir.0.join(path)).unwrap()
}
