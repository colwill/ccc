use crate::edit::{self, ResultSet, Stage, Store};
use crate::model::FileCache;
use crate::scan;
use ccc_plugin::tools::{tool, INTENT_DOC};
use ccc_plugin::{Fault, Handler};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

// the edit tools that stage a change, each of which must say why
pub const STAGING: &[&str] = &["edit_rename", "edit_replace", "edit_delete", "edit_insert", "edit_text", "edit_move"];

// the project as this plugin last read it
struct Map {
    // the server's generation this read matches - none once a write of this plugin's moved the files
    gen: Option<u64>,
    // each file's mtime and size when it was read, so one unchanged is not parsed again
    stamps: BTreeMap<PathBuf, (u128, u64)>,
    caches: Vec<FileCache>,
}

// the project a host serves
struct Served {
    root: PathBuf,
    map: RwLock<Map>,
    store: Mutex<Store>,
}

pub fn handler() -> Handler {
    let served: Arc<RwLock<Option<Arc<Served>>>> = Arc::default();
    Arc::new(move |method: &str, params: Value| {
        if method == ccc_plugin::HELLO {
            let root = PathBuf::from(params["root"].as_str().ok_or_else(|| Fault::new(400, "missing `root`"))?);
            let map = read(&root, None).map_err(|e| Fault::new(500, format!("reading {}: {e:#}", root.display())))?;
            let s = Served { root, map: RwLock::new(map), store: Mutex::new(Store::new()) };
            *served.write().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(s));
            return Ok(json!({}));
        }
        if method == "tools" {
            return Ok(json!({ "tools": tools() }));
        }
        let s = served
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| Fault::new(503, "the edit plugin was not told which project it serves"))?;
        match method {
            "rescanned" => {
                s.follow(params["gen"].as_u64());
                Ok(Value::Null)
            }
            "record" => Ok(json!({ "line": s.record(&params) })),
            "tool" => {
                s.follow(params["gen"].as_u64());
                Ok(s.call(params["name"].as_str().unwrap_or_default(), &params["args"]))
            }
            _ => Err(Fault::new(404, format!("the edit plugin has no `{method}`"))),
        }
    })
}

// the project's files read, each unchanged since `was` read it taken from there
fn read(root: &Path, was: Option<&Map>) -> anyhow::Result<Map> {
    let files = scan::collect_files(root)?;
    let stamps: BTreeMap<PathBuf, (u128, u64)> = files.iter().filter_map(|f| Some((f.clone(), stamp(&std::fs::metadata(f).ok()?)))).collect();
    let held: std::collections::HashMap<&Path, &FileCache> = was.map(|m| m.caches.iter().map(|c| (c.rel_path.as_path(), c)).collect()).unwrap_or_default();
    let caches = scan::build_caches_reusing(root, &files, |f| {
        let was = was?;
        let same = was.stamps.get(f).is_some_and(|s| stamps.get(f) == Some(s));
        let c = held.get(f.strip_prefix(root).ok()?)?;
        same.then(|| (*c).clone())
    });
    Ok(Map { gen: None, stamps, caches })
}

// a file's mtime (unix nanos) and size - it changed when either did
fn stamp(md: &std::fs::Metadata) -> (u128, u64) {
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    (mtime, md.len())
}

impl Served {
    // the map read again unless it already matches the server's generation `gen`
    fn follow(&self, gen: Option<u64>) {
        if gen.is_some() && self.map.read().unwrap_or_else(|p| p.into_inner()).gen == gen {
            return;
        }
        let mut map = self.map.write().unwrap_or_else(|p| p.into_inner());
        // another call may have read it while this one waited
        if gen.is_some() && map.gen == gen {
            return;
        }
        match read(&self.root, Some(&map)) {
            Ok(mut fresh) => {
                fresh.gen = gen;
                *map = fresh;
            }
            Err(e) => eprintln!("ccc-edit: reading {} again: {e:#}", self.root.display()),
        }
    }

    // A `find` or `references` answer kept as a handle, and the line that hands it to the
    // agent - nothing for an answer with no sites to edit.
    fn record(&self, params: &Value) -> String {
        let answer = &params["answer"];
        let sites = match params["kind"].as_str() {
            Some("references") => ResultSet::from_references(answer),
            _ => ResultSet::from_find(answer, params["pattern"].as_str().unwrap_or_default(), params["qualified"].as_bool().unwrap_or(false)),
        };
        if sites.sites.is_empty() || sites.pattern.is_empty() {
            return String::new();
        }
        let (n, capped) = (sites.sites.len(), sites.truncated);
        let id = self.store.lock().unwrap_or_else(|p| p.into_inner()).record(sites);
        if capped {
            format!("\nhandle: `{id}` - capped, so no edit tool takes it; narrow the lookup first\n")
        } else {
            format!("\nhandle: `{id}` ({n} site(s)) - pass result=\"{id}\" to `edit_rename`, `edit_replace`, `edit_delete` or `edit_insert`\n")
        }
    }

    // one edit tool's answer: its text, whether it is an error, whether it wrote, and the steps it took
    fn call(&self, name: &str, args: &Value) -> Value {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let need = |k: &str| s(k).ok_or_else(|| format!("missing `{k}`"));
        let flag = |k: &str| args.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        let stage = Stage {
            changeset: s("changeset"),
            apply: flag("apply"),
            skip: args
                .get("skip")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
            intent: s("intent"),
        };
        // a change no one can follow is refused - its intent is its subtitle on the replay
        if STAGING.contains(&name) && stage.intent.as_deref().map_or(true, |i| i.trim().is_empty()) {
            return failed(
                "error: missing `intent` - one terse line on why THIS change (`retry the charge on timeout`). A person watching the visualiser's replay reads and hears it as this step's subtitle, so say what this particular edit is for",
            );
        }
        let done = {
            let map = self.map.read().unwrap_or_else(|p| p.into_inner());
            let ctx = edit::Ctx { root: &self.root, caches: &map.caches };
            let mut store = self.store.lock().unwrap_or_else(|p| p.into_inner());
            let store = &mut *store;
            match name {
                "edit_rename" => need("result").and_then(|r| need("to").and_then(|to| edit::rename(&ctx, store, &r, &to, &stage))),
                "edit_replace" => need("result").and_then(|r| {
                    need("text").and_then(|t| {
                        let target = s("target").unwrap_or_else(|| "token".into());
                        edit::replace(&ctx, store, &r, &t, &target, &stage)
                    })
                }),
                "edit_delete" => need("result").and_then(|r| edit::delete(&ctx, store, &r, flag("force"), &stage)),
                "edit_insert" => need("result").and_then(|r| {
                    need("text").and_then(|t| {
                        let position = s("position").unwrap_or_else(|| "after".into());
                        edit::insert(&ctx, store, &r, &t, &position, &stage)
                    })
                }),
                "edit_text" => need("path").and_then(|p| {
                    edit::text(&ctx, store, &p, s("old").as_deref(), s("new").as_deref(), flag("all"), flag("delete"), &stage)
                }),
                "edit_move" => need("from").and_then(|f| need("to").and_then(|t| edit::move_path(&ctx, store, &f, &t, &stage))),
                "edit_apply" => need("changeset").and_then(|c| edit::apply(&self.root, store, &c)),
                "edit_discard" => edit::discard(store, s("changeset").as_deref()),
                "edit_revert" => need("changeset").and_then(|c| edit::revert(&self.root, store, &c)),
                _ => Err(format!("unknown edit tool '{name}'")),
            }
        };
        match done {
            Ok(done) => {
                // the files moved under the map - it is read again at the next call or notice
                if done.wrote {
                    self.map.write().unwrap_or_else(|p| p.into_inner()).gen = None;
                }
                json!({ "text": done.text, "error": false, "wrote": done.wrote, "activity": done.activity })
            }
            Err(e) => failed(&format!("error: {e}")),
        }
    }
}

fn failed(text: &str) -> Value {
    json!({ "text": text, "error": true, "wrote": false, "activity": [] })
}

// the tools this plugin adds to `ccc run` - each marked as one that writes
pub fn tools() -> Vec<Value> {
    let tools = vec![
        tool(
            "edit_rename",
            "CHANGES A NAME EVERYWHERE IT IS THE SAME SYMBOL, in one call instead of a read and an edit per file. Pass the `result` handle a `find` or `references` answer ends with, and `to`. A `references` handle renames that exact name; a `find` handle swaps the matched substring inside each identifier and keeps its case shape (`hello_all` -> `hi_all`, `HelloWorld` -> `HiWorld`). Renaming only the definitions would strand their callers, so each name is followed through every file the map ties to it - definitions, calls, usages, imports, re-exports, and lines the map does not index such as a `ccc:skip` body - provided it has exactly one definition and the lookup was not qualified. Only identifiers change: never a comment, a string, or the module segment of a path. Every same-named identifier it did NOT change is listed with the reason, under a new handle that pulls them in when passed back; comments and strings that spell the name are listed too, and a new name that collides with an existing definition is flagged. Stages a changeset and returns its diff - nothing is written until `edit_apply` (or apply=true).",
            json!({
                "result": {"type": "string", "description": "handle from `find` / `references` (or a follow-up handle an edit tool listed)"},
                "to": {"type": "string", "description": "the new name; for a `find` handle, what replaces the matched substring"},
                "changeset": {"type": "string", "description": "stage into this pending changeset instead of opening a new one"},
                "intent": {"type": "string", "description": INTENT_DOC},
                "skip": {"type": "array", "items": {"type": "string"}, "description": "`path:line` sites to leave alone"},
                "apply": {"type": "boolean", "description": "write it in this same call (default false)"},
            }),
            &["result", "to", "intent"],
        ),
        tool(
            "edit_replace",
            "REPLACES WHAT A HANDLE POINTS AT with the text you pass. `target`: `token` (default) - the identifier at each site, e.g. qualifying calls `charge` -> `billing::charge`; `line` - each site's whole line; `definition` - the whole function, type or constant a definition site names, signature through closing line, while the doc comments and attributes above it stay. Text without leading indentation of its own is laid at the indentation of what it replaces. Nothing beyond the handle's sites is touched; `skip` leaves `path:line` sites out. Stages a changeset and returns its diff.",
            json!({
                "result": {"type": "string", "description": "handle from `find` / `references`"},
                "text": {"type": "string", "description": "the replacement"},
                "target": {"type": "string", "enum": ["token", "line", "definition"], "description": "what at each site is replaced (default token)"},
                "changeset": {"type": "string", "description": "stage into this pending changeset instead of opening a new one"},
                "intent": {"type": "string", "description": INTENT_DOC},
                "skip": {"type": "array", "items": {"type": "string"}, "description": "`path:line` sites to leave alone"},
                "apply": {"type": "boolean", "description": "write it in this same call (default false)"},
            }),
            &["result", "text", "intent"],
        ),
        tool(
            "edit_delete",
            "REMOVES WHAT A HANDLE POINTS AT: a definition together with the doc comments and attributes stacked on it, a call that is a statement on its own, a single-name import, a marker note. Refuses while anything still names a deleted definition - those sites are listed under a handle you can pass straight back to delete them in the same changeset - unless force=true. Refuses per site where removal would break the code around it (a call whose value is used, one name out of an import list) and says so; `edit_replace` or `edit_text` those. Stages a changeset and returns its diff.",
            json!({
                "result": {"type": "string", "description": "handle from `find` / `references`"},
                "force": {"type": "boolean", "description": "delete even though other sites still name it (default false)"},
                "changeset": {"type": "string", "description": "stage into this pending changeset instead of opening a new one"},
                "intent": {"type": "string", "description": INTENT_DOC},
                "skip": {"type": "array", "items": {"type": "string"}, "description": "`path:line` sites to leave alone"},
                "apply": {"type": "boolean", "description": "write it in this same call (default false)"},
            }),
            &["result", "intent"],
        ),
        tool(
            "edit_insert",
            "ADDS CODE NEXT TO WHAT A HANDLE POINTS AT, without reading the file first: `position` `after` (default) or `before` the one site the handle names (use `skip` or a narrower lookup when it names more). Beside a definition the text lands after its closing line, or above its doc comments and attributes, with a blank line between; beside any other site it lands on the line after or before. Laid at the anchor's indentation unless the text brings its own. For a new function beside a related one, an import beside an existing one, a test after the last. Stages a changeset and returns its diff.",
            json!({
                "result": {"type": "string", "description": "handle from `find` / `references`"},
                "text": {"type": "string", "description": "the code to add"},
                "position": {"type": "string", "enum": ["after", "before"], "description": "which side of the site (default after)"},
                "changeset": {"type": "string", "description": "stage into this pending changeset instead of opening a new one"},
                "intent": {"type": "string", "description": INTENT_DOC},
                "skip": {"type": "array", "items": {"type": "string"}, "description": "`path:line` sites to leave alone"},
                "apply": {"type": "boolean", "description": "write it in this same call (default false)"},
            }),
            &["result", "text", "intent"],
        ),
        tool(
            "edit_text",
            "EVERY OTHER WRITE TO THIS PROJECT - lines inside a function, a config or doc file, a new file, a removed file. With `old`: replaces that exact text in `path`; it must occur once unless all=true, whitespace and indentation included. Without `old`: writes `new` as the whole file, creating it and its directories if needed. delete=true removes the file, and any directory that leaves empty. To move or rename a file or directory, use `edit_move`. The path stays inside the project root - no `..`, no symlinked directory or file, never `.git`, and under `.ccc` only map.json. Stages a changeset and returns its diff; pass apply=true to write it in the same call when the diff would tell you nothing new.",
            json!({
                "path": {"type": "string", "description": "project-relative path"},
                "old": {"type": "string", "description": "exact text to replace (omit to write the whole file)"},
                "new": {"type": "string", "description": "the replacement, or the whole file"},
                "all": {"type": "boolean", "description": "replace every occurrence of `old` (default false)"},
                "delete": {"type": "boolean", "description": "remove the file (default false)"},
                "changeset": {"type": "string", "description": "stage into this pending changeset instead of opening a new one"},
                "intent": {"type": "string", "description": INTENT_DOC},
                "apply": {"type": "boolean", "description": "write it in this same call (default false)"},
            }),
            &["path", "intent"],
        ),
        tool(
            "edit_move",
            "MOVES OR RENAMES A FILE OR A WHOLE DIRECTORY in one call, instead of writing each file again at its new path and removing the old one. `from` is a file or a directory; `to` is the path it becomes, which must be free (an empty directory may stand there). A directory goes with every file under it, hidden ones included; each file's text goes over as it is, and a directory the move empties is removed. Refuses a symlink inside, a file that is not text, a move into itself, and the paths `edit_text` refuses - outside the root, in `.git`, or under `.ccc` other than map.json. The diff gives one `rename old -> new` line per file rather than its text. Nothing that refers to the old path is changed - `find` those and fix them with `edit_text`, in the same changeset if you like. Stages a changeset and returns its diff.",
            json!({
                "from": {"type": "string", "description": "project-relative file or directory to move"},
                "to": {"type": "string", "description": "the project-relative path it becomes"},
                "changeset": {"type": "string", "description": "stage into this pending changeset instead of opening a new one"},
                "intent": {"type": "string", "description": INTENT_DOC},
                "apply": {"type": "boolean", "description": "write it in this same call (default false)"},
            }),
            &["from", "to", "intent"],
        ),
        tool(
            "edit_apply",
            "WRITES A STAGED CHANGESET - every file or none. Each file is checked against what it held when it was staged (one that changed since is refused, and the changeset stays pending), written through a temp file and an atomic rename, and the map is rescanned before this returns, so there is no `refresh` to call. A rename is verified by counting what in the project still carries the old name. The answer says `applied changeset <id>`; that id is what `edit_revert` takes.",
            json!({"changeset": {"type": "string", "description": "the id a staging call returned"}}),
            &["changeset"],
        ),
        tool(
            "edit_discard",
            "DROPS A STAGED CHANGESET without writing anything - every pending one when `changeset` is left out.",
            json!({"changeset": {"type": "string", "description": "the id to drop (optional)"}}),
            &[],
        ),
        tool(
            "edit_revert",
            "UNDOES AN APPLIED CHANGESET: every file it wrote is put back, files it created are removed and files it removed return - provided none has changed since, otherwise it refuses and names the file. The last 32 changesets applied while this server runs can be reverted.",
            json!({"changeset": {"type": "string", "description": "the id `edit_apply` reported"}}),
            &["changeset"],
        ),
    ];
    // a client can ask before each of these, as each writes - all but a discard can lose work
    tools
        .into_iter()
        .map(|mut t| {
            let discard = t["name"] == "edit_discard";
            t["annotations"] = json!({"readOnlyHint": false, "destructiveHint": !discard, "openWorldHint": false});
            t
        })
        .collect()
}
