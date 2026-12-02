use crate::config::{feed_path, FEED_NAME};
use crate::contracts::ContractIndex;
use crate::model::FileCache;
use crate::prompts::ask_json;
use crate::{edit, render, scan, vis};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

#[cfg(test)]
mod tests;

// each mapped file's mtime (unix nanos) and size when it was read
type Fingerprint = BTreeMap<PathBuf, (u128, u64)>;

// The project as the visualiser holds it: a map of its own, the model drawn
// from it, and the timeline played over it.
pub(crate) struct Live {
    pub(crate) root: PathBuf,
    pub(crate) root_label: String,
    // the server's generation this read matches - none until the server names one
    gen: Option<u64>,
    pub(crate) ts: String,
    pub(crate) caches: Vec<FileCache>,
    contracts: ContractIndex,
    stamps: Fingerprint,
    // held while the map is read again - see `rescan`
    rescanning: Arc<Mutex<()>>,
    // a git work tree, so its steps keep their branch and texts for replays
    git: bool,
    // the visualiser's model of this generation, built on first use
    vis_model: Mutex<Option<(String, Arc<vis::Model>)>>,
    // every edit step the server saw, for the visualiser to replay
    timeline: Mutex<Timeline>,
    // every mapped file as the timeline last saw it, so a change made by hand
    // lands on it too; none on a server without the page
    seen: Mutex<Option<Seen>>,
    // the edit ledger as far as it was read - how a write by another ccc
    // server is told from one made by hand
    others: Mutex<Others>,
    // the steps other ccc servers on the project shared, as far as they were read
    feed: Mutex<Feed>,
    // the requests behind the timeline's steps, read from agents' transcripts
    asks: Mutex<AsksCache>,
    // what agents read with their own tools, as far as their transcripts were read
    inspects: Mutex<crate::inspect::Reads>,
}

impl Live {
    // `root` read whole. `html`: the page is served, so changes made by hand
    // are watched for - only its timeline reads the texts kept for them.
    pub(crate) fn build(root: &Path, html: bool) -> anyhow::Result<Live> {
        let files = scan::collect_files(root)?;
        // stamped before they are read, so a write meanwhile is read again
        let stamps = stamps_of(&files);
        let caches = scan::build_caches(root, &files);
        let seen = html.then(|| seen_of(root, &caches));
        Ok(Live {
            root: root.to_path_buf(),
            root_label: root.file_name().and_then(|s| s.to_str()).unwrap_or(".").to_string(),
            gen: None,
            ts: render::now_ts(),
            contracts: ContractIndex::for_root(root, &caches),
            caches,
            stamps,
            rescanning: Default::default(),
            git: crate::git::is_repo(root),
            vis_model: Mutex::new(None),
            timeline: Mutex::new(Timeline::restored(root)),
            seen: Mutex::new(seen),
            // only what is applied from here on is news
            others: Mutex::new(Others { read: edit::ledger_len(root), ..Default::default() }),
            // and only what the others share from here on
            feed: Mutex::new(Feed { read: std::fs::metadata(feed_path(root)).map_or(0, |m| m.len()), ..Default::default() }),
            asks: Mutex::new(AsksCache::default()),
            inspects: Mutex::new(Default::default()),
        })
    }

    pub(crate) fn timeline(&self) -> std::sync::MutexGuard<'_, Timeline> {
        self.timeline.lock().unwrap_or_else(|p| p.into_inner())
    }

    // The visualiser's model of this map generation, built at most once.
    pub(crate) fn vis_model(&self) -> Arc<vis::Model> {
        let mut slot = self.vis_model.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((ts, model)) = slot.as_ref() {
            if ts == &self.ts {
                return Arc::clone(model);
            }
        }
        let model = Arc::new(vis::Model::build(&self.caches, &self.root, &self.root_label, &self.ts, &self.contracts));
        *slot = Some((self.ts.clone(), Arc::clone(&model)));
        model
    }
}

// The project read again as the server's map moves on to `gen`, logging what changed under it.
// One read at a time, so an older read never lands after a newer one.
pub(crate) fn rescan(live: &RwLock<Live>, gen: Option<u64>) {
    // notices are handled each on its own thread, so an older one can come in after a newer
    let at = |gen: Option<u64>| gen.is_some() && live.read().unwrap_or_else(|p| p.into_inner()).gen >= gen;
    if at(gen) {
        return;
    }
    let (root, one) = {
        let l = live.read().unwrap_or_else(|p| p.into_inner());
        (l.root.clone(), Arc::clone(&l.rescanning))
    };
    let _one = one.lock().unwrap_or_else(|p| p.into_inner());
    // another notice may have read it while this one waited
    if at(gen) {
        return;
    }
    let files = match scan::collect_files(&root) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("ccc-vis: reading {} again: {e:#}", root.display());
            return;
        }
    };
    let stamps = stamps_of(&files);
    let (caches, drafts) = {
        let l = live.read().unwrap_or_else(|p| p.into_inner());
        let held: std::collections::HashMap<&Path, &FileCache> = l.caches.iter().map(|c| (c.rel_path.as_path(), c)).collect();
        // a file unchanged since the map read it is taken from the map
        let caches = scan::build_caches_reusing(&root, &files, |f| {
            let same = l.stamps.get(f).is_some_and(|s| stamps.get(f) == Some(s));
            let c = held.get(f.strip_prefix(&root).ok()?)?;
            same.then(|| (*c).clone())
        });
        let drafts = l.found_drafts(&caches);
        (caches, drafts)
    };
    let contracts = ContractIndex::for_root(&root, &caches);
    {
        let mut l = live.write().unwrap_or_else(|p| p.into_inner());
        l.caches = caches;
        l.contracts = contracts;
        l.stamps = stamps;
        l.ts = render::now_ts();
        l.gen = gen;
        // `ts` has one-second resolution - two reads inside one second must not share a model
        *l.vis_model.get_mut().unwrap_or_else(|p| p.into_inner()) = None;
    }
    live.read().unwrap_or_else(|p| p.into_inner()).timeline_finish(drafts);
}

fn stamps_of(files: &[PathBuf]) -> Fingerprint {
    files.iter().filter_map(|f| std::fs::metadata(f).ok().map(|md| (f.clone(), stamp(&md)))).collect()
}

// a file's mtime (unix nanos) and size - it changed when either did
fn stamp(md: &std::fs::Metadata) -> (u128, u64) {
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    (mtime, md.len())
}

// edit steps the timeline keeps, and how many of the newest keep snapshots -
// an overview snapshot holds a whole generation's levels
pub(crate) const TIMELINE_STEPS: usize = 200;
const TIMELINE_SNAPSHOTS: usize = 50;
// how much of the feed's end a starting server reads its history back from
const RESTORE_BYTES: u64 = 4 << 20;
// a visualiser that asked this recently is open; only then are steps drawn
const VIS_OPEN: std::time::Duration = std::time::Duration::from_secs(600);

// The visualiser's history of edit steps and looks, oldest first.
pub(crate) struct Timeline {
    // this server's start, so a page can tell its numbering began again
    boot: u64,
    // this server among the others on the project's shared feed
    server: String,
    seq: u64,
    steps: std::collections::VecDeque<Logged>,
    // when a visualiser last asked for the timeline
    watched: Option<std::time::Instant>,
}

impl Timeline {
    fn new() -> Timeline {
        let boot = now_ms();
        Timeline {
            boot,
            server: format!("{}-{boot}", std::process::id()),
            seq: 0,
            steps: Default::default(),
            watched: None,
        }
    }

    pub(crate) fn open(&self) -> bool {
        self.watched.is_some_and(|t| t.elapsed() < VIS_OPEN)
    }

    // A timeline carried on from the steps the project's feed kept, so a restarted or fresh server
    // shows what every server's agents did before it, though without their snapshots.
    pub(crate) fn restored(root: &Path) -> Timeline {
        let mut tl = Timeline::new();
        let len = std::fs::metadata(feed_path(root)).map_or(0, |m| m.len());
        // only the tail is read; a line it cuts into does not parse and is passed over
        let (lines, _) = tail_since(&feed_path(root), len.saturating_sub(RESTORE_BYTES));
        let skip = lines.len().saturating_sub(TIMELINE_STEPS);
        for mut v in lines.into_iter().skip(skip) {
            if let Some(o) = v.as_object_mut() {
                o.remove("server");
            }
            as_inspect(&mut v);
            tl.log(Logged::bare(v));
        }
        tl
    }

    // Is this look on the timeline already - the step just logged, or the
    // same call another server's feed put down.
    fn holds(&self, look: &Value) -> bool {
        let same = |l: &Logged| l.json["status"] == "inspect" && l.json["intent"] == look["intent"];
        self.steps.back().is_some_and(same)
            || (look["call"].is_string() && self.steps.iter().any(|l| same(l) && l.json["call"] == look["call"]))
    }

    // A step onto the end, numbered, and the event as logged. Past the cap a look goes before an edit
    // (edits are what a replay is for), and only the newest steps keep their snapshots.
    fn log(&mut self, mut l: Logged) -> Value {
        self.seq += 1;
        l.json["seq"] = json!(self.seq);
        let json = l.json.clone();
        self.steps.push_back(l);
        while self.steps.len() > TIMELINE_STEPS {
            let older = self.steps.len() / 2;
            match self.steps.iter().take(older).position(|s| s.json["status"] == "inspect") {
                Some(i) => drop(self.steps.remove(i)),
                None => drop(self.steps.pop_front()),
            }
        }
        let n = self.steps.len();
        for old in self.steps.iter_mut().take(n.saturating_sub(TIMELINE_SNAPSHOTS)) {
            old.drawable = None;
            old.before = None;
            old.after = None;
        }
        json
    }
}

struct Logged {
    json: Value,
    // what the step's sides are drawn from, while it is among the newest -
    // none for a look, or a step another server shared
    drawable: Option<Arc<(edit::Activity, vis::Focus)>>,
    // each side drawn at its focus level, once a page asked for it
    before: Option<Arc<Value>>,
    after: Option<Arc<Value>>,
}

impl Logged {
    // a step with nothing to draw
    fn bare(json: Value) -> Logged {
        Logged { json, drawable: None, before: None, after: None }
    }
}

// a step on its way to the timeline
pub(crate) struct Draft {
    step: edit::Activity,
    event: vis::Event,
}

// A step logged before looks were inspects, as one now.
pub(crate) fn as_inspect(v: &mut Value) {
    if v["status"] != "read" {
        return;
    }
    v["status"] = json!("inspect");
    for key in ["files", "functions"] {
        for t in v.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            t["change"] = json!("inspect");
        }
    }
    if v["focus"]["change"] == "read" {
        v["focus"]["change"] = json!("inspect");
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

// the tool a change made outside the edit tools is put down to
pub const BY_HAND: &str = "by hand";
// and the tool a write another ccc server's ledger accounts for is put down to
pub const ELSEWHERE: &str = "another ccc server";
// changesets another server applied, kept to match the changes they made
const OTHERS_KEPT: usize = 64;
// an ask is looked for this long before the first step it could explain
const ASK_LEAD_SECS: i64 = 4 * 3600;
// agents' transcripts are read again at most this often
const ASKS_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

// what the edit ledger says other ccc servers applied lately
#[derive(Default)]
pub(crate) struct Others {
    // bytes of the ledger read so far
    pub(crate) read: u64,
    // applied, oldest first, each with the files a change was already put down to
    pub(crate) applied: std::collections::VecDeque<(edit::LedgerLine, BTreeSet<String>)>,
    // this server's own writes the ledger has yet to be read past - its steps came in from the
    // edit tools, so their lines are no other server's
    pub(crate) mine: BTreeSet<String>,
}

// past this the feed starts again - it carries news, and `ccc replay save`
// takes what a replay needs from it first
const FEED_MAX: u64 = 64 << 20;

// the shared feed as far as this server read it
#[derive(Default)]
pub(crate) struct Feed {
    pub(crate) read: u64,
    // changesets whose writes came in on the feed, and those the ledger
    // accounted for first - so neither puts a write on the timeline twice
    pub(crate) fed: BTreeSet<String>,
    pub(crate) ledgered: BTreeSet<String>,
}

// The JSON lines a shared log gained past byte `from`, and the byte they end at. A line still being
// written waits for the next read; a log shorter than `from` began again, so it is read from the top.
fn tail_since(path: &Path, from: u64) -> (Vec<Value>, u64) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return (Vec::new(), 0);
    };
    let from = if f.metadata().map_or(0, |m| m.len()) < from { 0 } else { from };
    let mut tail = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_err() || f.read_to_end(&mut tail).is_err() {
        return (Vec::new(), from);
    }
    let end = tail.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let lines = String::from_utf8_lossy(&tail[..end])
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    (lines, from + end as u64)
}

#[derive(Default)]
pub(crate) struct AsksCache {
    read: crate::prompts::Asks,
    turns: Vec<crate::prompts::Turn>,
    // when they were read, and from what time on
    at: Option<(std::time::Instant, i64)>,
}

// one timeline step, as grouping it by its ask needs it
pub(crate) struct StepRef {
    pub(crate) seq: u64,
    pub(crate) at: u64,
    pub(crate) human: bool,
    pub(crate) changeset: Option<String>,
    // the agent session a look came from, where its transcript said
    pub(crate) session: Option<String>,
    // the tool call a look was, where its transcript said
    pub(crate) call: Option<String>,
}

pub(crate) fn beat_of(s: &StepRef, t: &crate::prompts::Turn) -> Option<usize> {
    beat_at(s.at, s.changeset.as_deref(), s.call.as_deref(), t)
}

use crate::prompts::beat_at;

// Steps into runs by ask: the latest naming a step's changeset (staged under one ask, applied under the next)
// or, for a look, the last. Steps no transcript explains stay an agent's; hand edits run on their own.
pub(crate) fn group_by_ask(steps: &[StepRef], turns: &[crate::prompts::Turn]) -> Value {
    // a run - its kind, its ask, and each step's number with the beat it came in
    type Run<'t> = (&'static str, Option<&'t crate::prompts::Turn>, Vec<u64>, Vec<Option<usize>>);
    let named = crate::prompts::by_changeset(turns);
    let mut groups: Vec<Run> = Vec::new();
    for s in steps {
        let ask = crate::prompts::ask_of(s.human, s.changeset.as_deref(), s.session.as_deref(), s.at, turns, &named);
        let kind = match (s.human, ask) {
            (true, _) => "hand",
            (_, Some(_)) => "ask",
            _ => "agent",
        };
        let beat = ask.and_then(|t| beat_of(s, t));
        match groups.last_mut() {
            Some((k, a, seqs, beats)) if *k == kind && a.map(|t| &t.id) == ask.map(|t| &t.id) => {
                seqs.push(s.seq);
                beats.push(beat);
            }
            _ => groups.push((kind, ask, vec![s.seq], vec![beat])),
        }
    }
    json!({
        "groups": groups
            .iter()
            .map(|(kind, ask, seqs, beats)| json!({"kind": kind, "steps": seqs, "beats": beats, "ask": ask.map(ask_json)}))
            .collect::<Vec<_>>(),
    })
}

// does a file's new text still hold the lines a ledger line says were
// written to it - the first of them, at least
fn still_holds(written: &str, after: Option<&str>) -> bool {
    let mut lines = written.lines().map(str::trim).filter(|l| !l.is_empty()).take(8).peekable();
    match after {
        Some(text) => lines.all(|l| text.contains(l)),
        None => lines.peek().is_none(),
    }
}
// a file past this is watched but not kept, so a change to it lands on no step
const SEEN_TEXT_MAX: u64 = 1 << 20;

// what each mapped file held when the timeline last looked, by path
pub(crate) type Seen = BTreeMap<String, SeenFile>;

pub(crate) struct SeenFile {
    // mtime and size, so an untouched file is never read again
    stamp: Option<(u128, u64)>,
    // none - too big to keep, or not text
    text: Option<String>,
}

impl SeenFile {
    // the file as it is now - stamped before it is read, so a write between
    // the two is read again next time
    fn read(file: &Path) -> SeenFile {
        let md = std::fs::metadata(file).ok();
        let text = match &md {
            Some(m) if m.len() <= SEEN_TEXT_MAX => std::fs::read_to_string(file).ok(),
            _ => None,
        };
        SeenFile { stamp: md.as_ref().map(stamp), text }
    }
}

// every mapped file read as it is now
pub(crate) fn seen_of(root: &Path, caches: &[FileCache]) -> Seen {
    caches
        .iter()
        .map(|c| (crate::paths::path_str(&c.rel_path), SeenFile::read(&root.join(&c.rel_path))))
        .collect()
}

// changes made outside the edit tools, as one step of their own
fn hand_step(files: Vec<edit::FileText>) -> Vec<edit::Activity> {
    if files.is_empty() {
        return Vec::new();
    }
    vec![edit::Activity { changeset: String::new(), status: "edited", ops: Vec::new(), files, intent: Vec::new() }]
}

impl Live {
    // What changed on disk since the timeline last looked, but not through this server's edit tools -
    // another server's writes as its changesets, the rest by hand; what is read becomes what it saw.
    fn hand_edits(&self, next: &[FileCache]) -> Vec<edit::Activity> {
        let mut slot = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let Some(seen) = slot.as_mut() else {
            return Vec::new();
        };
        let mut files = Vec::new();
        let mut held = BTreeSet::new();
        for c in next {
            let path = crate::paths::path_str(&c.rel_path);
            let file = self.root.join(&c.rel_path);
            held.insert(path.clone());
            let now = std::fs::metadata(&file).ok().map(|m| stamp(&m));
            if now.is_some() && seen.get(&path).is_some_and(|s| s.stamp == now) {
                continue;
            }
            let read = SeenFile::read(&file);
            let after = read.text.clone();
            match seen.insert(path.clone(), read) {
                // read as text on both sides, and no longer saying the same
                Some(SeenFile { text: Some(before), .. }) if after.as_ref().is_some_and(|a| *a != before) => {
                    files.push(edit::FileText { path, before: Some(before), after })
                }
                // new to the map
                None if after.is_some() => files.push(edit::FileText { path, before: None, after }),
                _ => {}
            }
        }
        let gone: Vec<String> = seen.keys().filter(|p| !held.contains(*p)).cloned().collect();
        for path in gone {
            let was = seen.remove(&path);
            // let go of while still on disk - withdrawn, or not source - so nothing in it changed
            if self.root.join(&path).exists() {
                continue;
            }
            if let Some(SeenFile { text: Some(before), .. }) = was {
                files.push(edit::FileText { path, before: Some(before), after: None });
            }
        }
        drop(slot);
        let (mut found, hand) = self.written_elsewhere(files);
        found.extend(hand_step(hand));
        found
    }

    // Drafts for what changed under the map since it was read, taken while the
    // map still holds what each change started from.
    pub(crate) fn found_drafts(&self, next: &[FileCache]) -> Vec<Draft> {
        // what the feed says other servers wrote, before their writes are put down to anyone
        self.feed_in();
        let (theirs, hand): (Vec<_>, Vec<_>) = self.hand_edits(next).into_iter().partition(|a| a.status != "edited");
        let mut drafts = self.timeline_begin(ELSEWHERE, theirs);
        drafts.extend(self.timeline_begin(BY_HAND, hand));
        drafts
    }

    // Changes another ccc server wrote, told apart by the ledger every server appends to,
    // each as a step of its changeset; the rest were made by hand.
    fn written_elsewhere(&self, files: Vec<edit::FileText>) -> (Vec<edit::Activity>, Vec<edit::FileText>) {
        let mut others = self.others.lock().unwrap_or_else(|p| p.into_inner());
        let (lines, read) = edit::ledger_since(&self.root, others.read);
        others.read = read;
        let mut reverted: Vec<edit::LedgerLine> = Vec::new();
        for line in lines {
            // on the timeline already, as this server's own steps
            if others.mine.remove(&line.id) {
                continue;
            }
            if !line.reverted {
                others.applied.push_back((line, BTreeSet::new()));
                if others.applied.len() > OTHERS_KEPT {
                    others.applied.pop_front();
                }
            // a revert names only its changeset - its files are the ones it applied
            } else if let Some(i) = others.applied.iter().rposition(|(a, _)| a.id == line.id) {
                reverted.extend(others.applied.remove(i).map(|(a, _)| a));
            }
        }
        let mut steps: Vec<edit::Activity> = Vec::new();
        let mut hand = Vec::new();
        for f in files {
            let found = match reverted.iter().find(|r| r.files.iter().any(|(p, _)| *p == f.path)) {
                Some(r) => Some((r.id.clone(), "reverted", r.ops.clone(), r.intent.clone())),
                None => others
                    .applied
                    .iter()
                    .rposition(|(a, matched)| {
                        !matched.contains(&f.path)
                            && a.files.iter().any(|(p, w)| *p == f.path && still_holds(w, f.after.as_deref()))
                    })
                    .map(|i| {
                        let (a, matched) = &mut others.applied[i];
                        // a write is matched once - a later change to the file is someone else's
                        matched.insert(f.path.clone());
                        (a.id.clone(), "applied", a.ops.clone(), a.intent.clone())
                    }),
            };
            let Some((id, status, ops, intent)) = found else {
                hand.push(f);
                continue;
            };
            // a write the shared feed already put on the timeline, part by part
            {
                let mut feed = self.feed.lock().unwrap_or_else(|p| p.into_inner());
                if feed.fed.contains(&id) {
                    continue;
                }
                feed.ledgered.insert(id.clone());
            }
            match steps.iter_mut().find(|s| s.changeset == id && s.status == status) {
                Some(s) => s.files.push(f),
                None => steps.push(edit::Activity { changeset: id, status, ops, files: vec![f], intent }),
            }
        }
        (steps, hand)
    }

    // The timeline's steps grouped by the ask behind them, the transcripts
    // read again only when they are older than a moment.
    pub(crate) fn timeline_asks(&self) -> Value {
        let steps: Vec<StepRef> = self
            .timeline()
            .steps
            .iter()
            .map(|l| StepRef {
                seq: l.json["seq"].as_u64().unwrap_or(0),
                at: l.json["at"].as_u64().unwrap_or(0),
                human: l.json["by"] == "human",
                changeset: l.json["changeset"].as_str().map(str::to_string),
                session: l.json["session"].as_str().map(str::to_string),
                call: l.json["call"].as_str().map(str::to_string),
            })
            .collect();
        let Some(first) = steps.first() else {
            return json!({"groups": []});
        };
        let since = (first.at / 1000) as i64 - ASK_LEAD_SECS;
        let mut cache = self.asks.lock().unwrap_or_else(|p| p.into_inner());
        let fresh = cache.at.is_some_and(|(when, from)| when.elapsed() < ASKS_EVERY && from <= since);
        if !fresh {
            cache.turns = cache.read.since(&self.root, since);
            cache.at = Some((std::time::Instant::now(), since));
        }
        group_by_ask(&steps, &cache.turns)
    }

    // A write found its files as the timeline last saw them, or someone changed them by hand first -
    // a step of its own before the write's. What the write left becomes what the timeline saw.
    pub(crate) fn hand_edits_before(&self, steps: &[edit::Activity]) -> Vec<edit::Activity> {
        let mut slot = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let Some(seen) = slot.as_mut() else {
            return Vec::new();
        };
        let mut files = Vec::new();
        let mut first = BTreeSet::new();
        let written = steps.iter().filter(|s| matches!(s.status, "applied" | "reverted"));
        for f in written.flat_map(|s| &s.files) {
            // a write made in several steps starts from the disk only at its first
            let found = seen.get(&f.path).filter(|_| first.insert(f.path.clone()));
            if let Some(SeenFile { text: Some(was), .. }) = found {
                if f.before.as_ref() != Some(was) {
                    files.push(edit::FileText { path: f.path.clone(), before: Some(was.clone()), after: f.before.clone() });
                }
            }
            match f.after {
                Some(_) => seen.insert(f.path.clone(), SeenFile::read(&self.root.join(&f.path))),
                None => seen.remove(&f.path),
            };
        }
        hand_step(files)
    }

    // This server's applied or reverted changesets, never another's when the shared ledger is read back
    // (taken back if a rescan read them first). Only while changes by hand are watched for.
    fn written_here(&self, steps: &[edit::Activity]) {
        if self.seen.lock().unwrap_or_else(|p| p.into_inner()).is_none() {
            return;
        }
        let ids: BTreeSet<&str> =
            steps.iter().filter(|s| matches!(s.status, "applied" | "reverted")).map(|s| s.changeset.as_str()).collect();
        let mut others = self.others.lock().unwrap_or_else(|p| p.into_inner());
        for id in ids {
            let held = others.applied.len();
            others.applied.retain(|(a, _)| a.id != id);
            // a line read already needs no skipping
            if others.applied.len() == held {
                others.mine.insert(id.to_string());
            }
        }
    }

    // A write's steps as the server hands them over, before it reads the map
    // again - a change by hand the write found on disk first, then each step.
    pub(crate) fn steps(&self, tool: &str, activity: Vec<edit::Activity>) {
        self.written_here(&activity);
        let hand = self.hand_edits_before(&activity);
        let mut drafts = self.timeline_begin(BY_HAND, hand);
        drafts.extend(self.timeline_begin(tool, activity));
        self.timeline_finish(drafts);
    }

    // First half of logging edit steps: each split into parts, read into an event before the map moves on.
    // Nothing is drawn until a page asks, so an edit to a big project waits on no drawing.
    pub(crate) fn timeline_begin(&self, tool: &str, steps: Vec<edit::Activity>) -> Vec<Draft> {
        if steps.is_empty() {
            return Vec::new();
        }
        let lang_of = |p: &str| {
            self.caches
                .iter()
                .find(|c| crate::paths::path_str(&c.rel_path) == p)
                .map(|c| c.language)
                .or_else(|| crate::languages::Language::from_path(Path::new(p)))
        };
        steps
            .iter()
            .flat_map(|step| vis::split(step, lang_of))
            .map(|(step, part)| {
                let mut event = vis::event(0, now_ms(), tool, &step, lang_of);
                event.json["part"] = part.as_ref().map_or(Value::Null, vis::Part::json);
                Draft { step, event }
            })
            .collect()
    }

    // One side of a step drawn at its focus: a function's logic from the step's text through this map,
    // a wider view (or a staged step's unmapped after side) from the map that side's text would make.
    fn side_of(&self, m: &vis::Model, step: &edit::Activity, focus: &vis::Focus, after: bool) -> Option<Arc<Value>> {
        let flow = matches!(focus, vis::Focus::Flow(_));
        if !flow || (after && step.status == "staged") {
            let (caches, m) = self.proposed(step, after);
            return m.snapshot(&caches, step, focus, after);
        }
        m.snapshot(&self.caches, step, focus, after)
    }

    // Second half, once any write is in the map: the steps logged with what their sides are drawn from,
    // and this server's own shared on the project's feed.
    pub(crate) fn timeline_finish(&self, drafts: Vec<Draft>) {
        if drafts.is_empty() {
            return;
        }
        let mut logged = Vec::with_capacity(drafts.len());
        // what each side held, kept as git objects so a saved replay draws it again
        let mut kept = std::collections::HashMap::new();
        for d in drafts {
            let mut json = d.event.json;
            if self.git && json["tool"] != ELSEWHERE {
                json["texts"] = crate::git::texts_of(&self.root, &d.step.files, &mut kept);
            }
            // a discarded step is drawn already, as the step that staged it
            let drawable = (d.step.status != "discarded").then(|| Arc::new((d.step, d.event.focus)));
            logged.push(Logged { json, drawable, before: None, after: None });
        }
        let shared: Vec<Value> = {
            let mut tl = self.timeline();
            logged.into_iter().map(|l| tl.log(l)).collect()
        };
        // another server's writes are its own to share; a change by hand goes on
        // for replays, though every server finds those for itself
        let own: Vec<Value> = shared.into_iter().filter(|e| e["tool"] != ELSEWHERE).collect();
        self.feed_out(&own);
    }

    // The map as one side of a step leaves it - each file it moves read from
    // that side's text - so a side no map held draws at any level.
    fn proposed(&self, step: &edit::Activity, after: bool) -> (Vec<FileCache>, vis::Model) {
        let moved = |c: &FileCache| step.files.iter().any(|f| f.path == crate::paths::path_str(&c.rel_path));
        let mut caches: Vec<FileCache> = self.caches.iter().filter(|c| !moved(c)).cloned().collect();
        caches.extend(step.files.iter().filter_map(|f| {
            let text = if after { f.after.as_deref() } else { f.before.as_deref() }?;
            scan::read_one(Path::new(&f.path), text)
        }));
        caches.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let model = vis::Model::build(&caches, &self.root, &self.root_label, &self.ts, &self.contracts);
        (caches, model)
    }

    // the steps after `since`, light - their snapshots wait for `/vis/event`;
    // asking marks a visualiser open
    pub(crate) fn timeline_since(&self, since: u64) -> Value {
        self.feed_in();
        let mut tl = self.timeline();
        tl.watched = Some(std::time::Instant::now());
        let steps: Vec<Value> = tl
            .steps
            .iter()
            .filter(|l| l.json["seq"].as_u64().is_some_and(|s| s > since))
            .map(|l| {
                let mut v = l.json.clone();
                v["snapshot"] = json!(l.drawable.is_some() || (self.git && edit::keeps_texts(&l.json)));
                v
            })
            .collect();
        json!({
            "boot": tl.boot,
            "latest": tl.seq,
            "first": tl.steps.front().map(|l| l.json["seq"].clone()),
            "generated": self.ts,
            "events": steps,
        })
    }

    // One step whole: its event and each side drawn at its level when a page first asks, then kept.
    // The timeline is let go while drawing, as a big project's map takes a moment to draw.
    pub(crate) fn timeline_step(&self, seq: u64) -> Option<Value> {
        let at = |l: &&Logged| l.json["seq"].as_u64() == Some(seq);
        let (json, drawable, mut before, mut after) = {
            let tl = self.timeline();
            let l = tl.steps.iter().find(at)?;
            (l.json.clone(), l.drawable.clone(), l.before.clone(), l.after.clone())
        };
        // one logged before this server started, or shared by another, is put
        // back together from the texts kept of it
        let drawable = drawable.or_else(|| self.rebuilt(&json));
        if let Some(d) = drawable.filter(|_| before.is_none() && after.is_none()) {
            let (step, focus) = &*d;
            let model = self.vis_model();
            before = self.side_of(&model, step, focus, false);
            if matches!(step.status, "applied" | "reverted" | "edited" | "staged") {
                after = self.side_of(&model, step, focus, true);
            }
            let mut tl = self.timeline();
            if let Some(l) = tl.steps.iter_mut().find(|l| l.json["seq"].as_u64() == Some(seq)) {
                l.before = before.clone();
                l.after = after.clone();
            }
        }
        let side = |s: &Option<Arc<Value>>| s.as_deref().cloned().unwrap_or(Value::Null);
        Some(json!({"event": json, "before": side(&before), "after": side(&after)}))
    }

    // One step of a saved replay drawn each side from the texts the replay plugin opened for it;
    // `files` is none when one of them is gone, and the step is shown undrawn.
    pub(crate) fn draw(&self, json: Value, files: Option<Vec<edit::FileText>>) -> Value {
        let (before, after) = match files {
            Some(files) => {
                let (step, focus) = self.drawable(&json, files);
                let model = self.vis_model();
                let before = self.side_of(&model, &step, &focus, false);
                let after = if matches!(step.status, "applied" | "reverted" | "edited" | "staged") { self.side_of(&model, &step, &focus, true) } else { None };
                (before, after)
            }
            None => (None, None),
        };
        let side = |s: Option<Arc<Value>>| s.as_deref().cloned().unwrap_or(Value::Null);
        json!({"event": json, "before": side(before), "after": side(after)})
    }

    // A step rebuilt from the texts the feed kept as git objects, to draw like one this server took.
    // For one logged before it started or by another server; none without git or texts, or with one gone.
    fn rebuilt(&self, json: &Value) -> Option<Arc<(edit::Activity, vis::Focus)>> {
        if !self.git || !edit::keeps_texts(json) {
            return None;
        }
        // a side the step had no file on is none; one it had must still be there
        let text = |v: &Value| match v.as_str() {
            Some(id) => crate::git::blob_text(&self.root, id).map(Some),
            None => Some(None),
        };
        let mut files = Vec::new();
        for t in json["texts"].as_array()? {
            files.push(edit::FileText { path: t["path"].as_str()?.to_string(), before: text(&t["before"])?, after: text(&t["after"])? });
        }
        Some(Arc::new(self.drawable(json, files)))
    }

    // a logged step and its files' texts, as a step drawn like one this server took
    fn drawable(&self, json: &Value, files: Vec<edit::FileText>) -> (edit::Activity, vis::Focus) {
        let status = match json["status"].as_str() {
            Some("staged") => "staged",
            Some("applied") => "applied",
            Some("reverted") => "reverted",
            _ => "edited",
        };
        let step = edit::Activity {
            changeset: json["changeset"].as_str().unwrap_or_default().to_string(),
            status,
            ops: Vec::new(),
            files,
            intent: Vec::new(),
        };
        let lang_of = |p: &str| {
            self.caches
                .iter()
                .find(|c| crate::paths::path_str(&c.rel_path) == p)
                .map(|c| c.language)
                .or_else(|| crate::languages::Language::from_path(Path::new(p)))
        };
        let focus = vis::event(0, 0, json["tool"].as_str().unwrap_or_default(), &step, lang_of).focus;
        (step, focus)
    }

    // An agent's look at the code through a read tool, logged as an inspect
    // of its own and shared - unless it is the look just logged.
    pub(crate) fn timeline_look(&self, tool: &str, what: &str, sites: &[(String, usize, bool)], why: Option<String>) {
        let Some(mut ev) = vis::look(now_ms(), tool, what, sites, &self.caches) else {
            return;
        };
        ev.json["why"] = json!(why);
        let shared = {
            let mut tl = self.timeline();
            if tl.holds(&ev.json) {
                return;
            }
            tl.log(Logged::bare(ev.json))
        };
        self.feed_out(&[shared]);
    }

    // What agents read with their own tools since the last time - a `Read`,
    // a `cat` - each an inspect logged and shared like a read tool's look.
    pub(crate) fn timeline_inspects(&self) {
        let reads = self.inspects.lock().unwrap_or_else(|p| p.into_inner()).fresh(&self.root);
        self.timeline_reads(reads);
    }

    // reads onto the timeline, each once, whichever server's transcripts or feed it came by
    pub(crate) fn timeline_reads(&self, reads: Vec<crate::inspect::Read>) {
        if reads.is_empty() {
            return;
        }
        let shared: Vec<Value> = {
            let mut tl = self.timeline();
            let mut shared = Vec::new();
            for r in reads {
                let Some(mut ev) = vis::look(r.at_ms, &r.tool, &r.what(), &r.sites(&self.caches), &self.caches) else {
                    continue;
                };
                ev.json["call"] = json!(r.call);
                ev.json["session"] = json!(r.session);
                ev.json["why"] = json!(r.why);
                if !tl.holds(&ev.json) {
                    shared.push(tl.log(Logged::bare(ev.json)));
                }
            }
            shared
        };
        self.feed_out(&shared);
    }

    // this server's own steps onto the project's shared feed
    fn feed_out(&self, events: &[Value]) {
        if events.is_empty() {
            return;
        }
        let server = self.timeline().server.clone();
        // the branch a step was taken on, which its replay is saved under
        let branch = if self.git { crate::git::branch_of(&self.root) } else { None };
        let mut text = String::new();
        for e in events {
            let mut e = e.clone();
            e["server"] = json!(server);
            e["branch"] = json!(branch);
            text.push_str(&e.to_string());
            text.push('\n');
        }
        let path = feed_path(&self.root);
        let wrote = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().unwrap_or(&self.root))?;
            if std::fs::metadata(&path).is_ok_and(|m| m.len() > FEED_MAX) {
                std::fs::write(&path, "")?;
            }
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
            std::io::Write::write_all(&mut f, text.as_bytes())
        })();
        if wrote.is_ok() {
            let _ = crate::git::ignore_path(
                &self.root,
                &format!("/.ccc/{FEED_NAME}"),
                "timeline steps the ccc servers on this project share",
            );
        }
    }

    // What the other servers shared since the feed was last read, onto this
    // timeline - a write the ledger already accounted for excepted.
    fn feed_in(&self) {
        let mut feed = self.feed.lock().unwrap_or_else(|p| p.into_inner());
        let (lines, read) = tail_since(&feed_path(&self.root), feed.read);
        feed.read = read;
        if lines.is_empty() {
            return;
        }
        let mut tl = self.timeline();
        let me = tl.server.clone();
        for mut v in lines {
            // its own, and changes by hand, which every server finds for itself
            if v["server"].as_str() == Some(me.as_str()) || v["by"] == "human" {
                continue;
            }
            as_inspect(&mut v);
            // a read this server found in the same transcript first
            if v["status"] == "inspect" && tl.holds(&v) {
                continue;
            }
            let write = matches!(v["status"].as_str(), Some("applied" | "reverted"));
            if let Some(id) = v["changeset"].as_str().filter(|_| write) {
                if feed.ledgered.contains(id) {
                    continue;
                }
                feed.fed.insert(id.to_string());
            }
            if let Some(o) = v.as_object_mut() {
                o.remove("server");
            }
            tl.log(Logged::bare(v));
        }
    }
}
