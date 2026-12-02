use crate::model::FileCache;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

mod confine;
mod diff;
mod files;
mod ledger;
mod lines;
mod names;
mod sweep;
mod symbols;
mod syntax;
mod write;

pub use confine::confine;
pub use diff::{hunks, unified, Hunk};
pub use files::{move_path, text};
// the ledger's read side is in the default build, where `prompts` reads it - this crate writes it
pub use ccc_prompts::ledger::{applied_ids, changeset_ids, ledger, ledger_len, ledger_since, LedgerLine, LEDGER_NAME};
use ccc_prompts::ledger::APPLIED_PHRASE;
pub use symbols::{delete, insert, rename, replace};
pub use write::{apply, discard, revert};

use diff::preview;

// result handles kept per server - the oldest is dropped first
const MAX_RESULTS: usize = 64;
// applied changesets kept for `edit_revert`
const MAX_APPLIED: usize = 32;
// diff lines one answer carries before it counts the rest
const DIFF_CAP: usize = 300;
// rows a section lists before it counts the rest
const LIST_CAP: usize = 40;
// source text a listed row quotes
const QUOTE_CAP: usize = 100;
// written text kept per file in the ledger
const LEDGER_TEXT_CAP: usize = 2000;
// the only `.ccc` files a person edits by hand - the rest is generated or a ledger
const CCC_WRITABLE: &[&str] = &["map.json"];
// wrappers a call may sit in and still be the whole of its statement
const CALL_WRAPPERS: &[&str] = &["await_expression", "await", "try_expression", "parenthesized_expression"];
// files one move carries - each is held as text until it is written
const MAX_MOVE: usize = 5000;

// one place a `find` or `references` answer pointed at
#[derive(Debug, Clone)]
pub struct Site {
    pub path: String,
    pub line: usize,
    // the identifier as the map indexed it - none for a note
    pub name: Option<String>,
    // func | const | type | call | use | import | reexport | note | site
    pub kind: String,
}

// what a handle stands for
#[derive(Debug, Clone)]
pub struct ResultSet {
    pub id: String,
    // find | references | leftovers | live
    pub origin: String,
    // the part of a name the lookup matched - a `find` substring in any case or the exact `references` name
    pub pattern: String,
    pub exact: bool,
    // a qualifier narrowed the lookup so other same-named sites are not presumed to be the symbol
    pub qualified: bool,
    // the answer was capped so the handle does not hold every site
    pub truncated: bool,
    pub sites: Vec<Site>,
}

impl ResultSet {
    // the sites a `find` answer listed - `pattern` is the unqualified part of its query
    pub fn from_find(v: &Value, pattern: &str, qualified: bool) -> ResultSet {
        ResultSet {
            id: String::new(),
            origin: "find".into(),
            pattern: pattern.to_ascii_lowercase(),
            exact: false,
            qualified,
            truncated: v.get("truncated").and_then(|t| t.as_bool()).unwrap_or(false),
            sites: rows(v, "results", None),
        }
    }

    // the definitions and references a `references` answer listed
    pub fn from_references(v: &Value) -> ResultSet {
        let name = v.get("name").and_then(|n| n.as_str()).unwrap_or_default();
        let mut sites = rows(v, "definitions", Some(name));
        sites.extend(rows(v, "references", Some(name)));
        ResultSet {
            id: String::new(),
            origin: "references".into(),
            pattern: name.to_string(),
            exact: true,
            qualified: v.get("qualifier").is_some_and(|q| q.is_string()),
            truncated: v.get("truncated").and_then(|t| t.as_bool()).unwrap_or(false),
            sites,
        }
    }

    // does an identifier carry what this lookup matched
    fn matches(&self, ident: &str) -> bool {
        if self.exact {
            ident == self.pattern
        } else {
            !self.pattern.is_empty() && ident.to_ascii_lowercase().contains(&self.pattern)
        }
    }

    // the same lookup narrowed to other sites - a follow-up handle inherits how names are rewritten
    fn derived(&self, origin: &str, sites: Vec<Site>) -> ResultSet {
        ResultSet {
            id: String::new(),
            origin: origin.into(),
            pattern: self.pattern.clone(),
            exact: self.exact,
            qualified: self.qualified,
            truncated: false,
            sites,
        }
    }
}

// the rows of one answer array as sites
fn rows(v: &Value, key: &str, name: Option<&str>) -> Vec<Site> {
    v.get(key)
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let path = r.get("file")?.as_str()?.to_string();
            let line = r.get("line")?.as_u64()? as usize;
            let kind = r.get("kind").and_then(|k| k.as_str()).unwrap_or("site").to_string();
            let name = if kind == "note" {
                None
            } else {
                name.map(str::to_string)
                    .or_else(|| r.get("name").and_then(|n| n.as_str()).map(str::to_string))
            };
            Some(Site { path, line, name, kind })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct FileChange {
    // none - the file did not exist when it was first staged
    before: Option<String>,
    // none - the changeset removes the file
    after: Option<String>,
}

// edits staged together and applied together
#[derive(Debug, Clone)]
pub struct Changeset {
    pub id: String,
    ops: Vec<String>,
    files: BTreeMap<String, FileChange>,
    // identifiers renamed old to new - counted again once applied
    renames: BTreeMap<String, String>,
    // files moved whole, new path to old - told as a move rather than a removal and a new file
    moved: BTreeMap<String, String>,
    // why, one terse line per staging call that gave one - for the timeline
    intents: Vec<String>,
    // each staging call's own change, in the order they came - so the
    // timeline replays the changeset the way it was built
    calls: Vec<Activity>,
}

// handles, pending changesets and the recently applied ones, for one server
pub struct Store {
    seq: u64,
    // per process so a changeset id stays unique in the ledger across restarts
    tag: String,
    results: Vec<ResultSet>,
    pending: BTreeMap<String, Changeset>,
    applied: Vec<Changeset>,
}

impl Default for Store {
    fn default() -> Self {
        Store::new()
    }
}

impl Store {
    pub fn new() -> Store {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Store {
            seq: 0,
            tag: format!(
                "{}{}",
                base36(secs % 36u64.pow(5)),
                base36(u64::from(std::process::id()) % 1296)
            ),
            results: Vec::new(),
            pending: BTreeMap::new(),
            applied: Vec::new(),
        }
    }

    // keep a result and hand back its handle
    pub fn record(&mut self, mut r: ResultSet) -> String {
        self.seq += 1;
        r.id = format!("r{}", self.seq);
        let id = r.id.clone();
        self.results.push(r);
        if self.results.len() > MAX_RESULTS {
            self.results.remove(0);
        }
        id
    }

    fn result(&self, id: &str) -> Result<ResultSet, String> {
        self.results
            .iter()
            .find(|r| r.id == id.trim())
            .cloned()
            .ok_or_else(|| {
                format!(
                    "no result handle `{id}` - handles come from `find` and `references`, and the newest \
                     {MAX_RESULTS} are kept; run the lookup again"
                )
            })
    }

    // the changeset to stage into - taken out while it is worked on
    fn open(&mut self, id: Option<&str>) -> Result<Changeset, String> {
        match id.map(str::trim).filter(|i| !i.is_empty()) {
            Some(id) => self.pending.remove(id).ok_or_else(|| {
                if self.applied.iter().any(|c| c.id == id) {
                    format!("changeset `{id}` is already applied - stage into a new one")
                } else {
                    format!("no pending changeset `{id}`")
                }
            }),
            None => {
                self.seq += 1;
                Ok(Changeset {
                    id: format!("c{}-{}", self.seq, self.tag),
                    ops: Vec::new(),
                    files: BTreeMap::new(),
                    renames: BTreeMap::new(),
                    moved: BTreeMap::new(),
                    intents: Vec::new(),
                    calls: Vec::new(),
                })
            }
        }
    }
}

// what an edit reads - the project root and the map built from it
pub struct Ctx<'a> {
    pub root: &'a Path,
    pub caches: &'a [FileCache],
}

// how a staging call is carried out
#[derive(Debug, Default)]
pub struct Stage {
    // add to this pending changeset rather than opening a new one
    pub changeset: Option<String>,
    // write it straight away once staged
    pub apply: bool,
    // `path:line` sites to leave untouched
    pub skip: Vec<String>,
    // why, in one terse line - shown beside the step on the visualiser's timeline
    pub intent: Option<String>,
}

// an intent past this is cut - a note beside a step, not a description
const INTENT_MAX: usize = 120;

// what a call produced - the answer, and whether anything reached the disk
#[derive(Debug)]
pub struct Outcome {
    pub text: String,
    pub wrote: bool,
    // what the call did to the code, for the visualiser's timeline
    pub activity: Vec<Activity>,
}

// one step of an edit's life - the server's timeline and the visualiser read it without this crate
pub use ccc_core::step::{Activity, FileText};

impl Changeset {
    // where a file this changeset moved came from - only while the old path stays removed and the new one holds text
    fn origin(&self, rel: &str) -> Option<&str> {
        let old = self.moved.get(rel)?;
        let gone = self.files.get(old).is_some_and(|fc| fc.before.is_some() && fc.after.is_none());
        let here = self.files.get(rel).is_some_and(|fc| fc.after.is_some());
        (gone && here).then_some(old.as_str())
    }

    // the files this changeset moves, as one step; a revert runs the change
    // backwards, so its before and after swap
    fn activity(&self, status: &'static str) -> Activity {
        let backwards = status == "reverted";
        Activity {
            changeset: self.id.clone(),
            status,
            ops: self.ops.clone(),
            files: self
                .files
                .iter()
                .filter(|(_, fc)| fc.before != fc.after)
                .map(|(path, fc)| {
                    let (before, after) = if backwards {
                        (fc.after.clone(), fc.before.clone())
                    } else {
                        (fc.before.clone(), fc.after.clone())
                    };
                    FileText { path: path.clone(), before, after }
                })
                .collect(),
            intent: self.intents.clone(),
        }
    }

    // the files this changeset moves, one step per staging call in the order
    // they came; a revert runs them backwards, each with its sides swapped
    fn steps(&self, status: &'static str) -> Vec<Activity> {
        if self.calls.is_empty() {
            return vec![self.activity(status)];
        }
        let mut steps: Vec<Activity> = self.calls.iter().map(|c| Activity { status, ..c.clone() }).collect();
        if status == "reverted" {
            steps.reverse();
            for f in steps.iter_mut().flat_map(|s| s.files.iter_mut()) {
                std::mem::swap(&mut f.before, &mut f.after);
            }
        }
        steps
    }
}

// staging

// run one staging op against a changeset, which stays as it was if the op fails, then apply when asked
fn staged(
    ctx: &Ctx,
    store: &mut Store,
    stage: &Stage,
    op: impl FnOnce(&Ctx, &mut Store, &mut Changeset) -> Result<String, String>,
) -> Result<Outcome, String> {
    let base = store.open(stage.changeset.as_deref())?;
    let mut cs = base.clone();
    let report = match op(ctx, store, &mut cs) {
        Ok(r) => r,
        Err(e) => {
            if stage.changeset.is_some() {
                store.pending.insert(base.id.clone(), base);
            }
            return Err(e);
        }
    };
    // its first line, kept short
    let why: Option<String> = stage
        .intent
        .as_deref()
        .and_then(|i| i.lines().next())
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| w.chars().take(INTENT_MAX).collect());
    // the same reason given call after call is one reason
    if let Some(w) = why.clone().filter(|w| cs.intents.last() != Some(w)) {
        cs.intents.push(w);
    }
    // this call's own change, from the text it found to the text it left
    let files: Vec<FileText> = cs
        .files
        .iter()
        .filter_map(|(rel, fc)| {
            let found = base.files.get(rel).map_or(&fc.before, |b| &b.after);
            (*found != fc.after).then(|| FileText { path: rel.clone(), before: found.clone(), after: fc.after.clone() })
        })
        .collect();
    let activity: Vec<Activity> = if files.is_empty() {
        Vec::new()
    } else {
        let call = Activity {
            changeset: cs.id.clone(),
            status: "staged",
            ops: cs.ops.get(base.ops.len()..).unwrap_or_default().to_vec(),
            files,
            intent: why.into_iter().collect(),
        };
        cs.calls.push(call.clone());
        vec![call]
    };
    let id = cs.id.clone();
    let mut text = format!("{report}\n{}", preview(&cs));
    store.pending.insert(id.clone(), cs);
    if stage.apply {
        let done = apply(ctx.root, store, &id)?;
        text.push('\n');
        text.push_str(&done.text);
        return Ok(Outcome { text, wrote: true, activity: done.activity });
    }
    text.push_str(&format!(
        "\nnext: `edit_apply` changeset=\"{id}\" to write it, `edit_discard` to drop it, or pass \
         changeset=\"{id}\" to another edit tool to stage more into it\n"
    ));
    Ok(Outcome { text, wrote: false, activity })
}

// a listed section, capped
fn section(out: &mut String, title: &str, rows: &[String]) {
    if rows.is_empty() {
        return;
    }
    out.push_str(&format!("\n## {title} ({})\n", rows.len()));
    for r in rows.iter().take(LIST_CAP) {
        out.push_str(r);
        out.push('\n');
    }
    if rows.len() > LIST_CAP {
        out.push_str(&format!("… and {} more\n", rows.len() - LIST_CAP));
    }
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut s = Vec::new();
    loop {
        s.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

#[cfg(test)]
mod tests;
