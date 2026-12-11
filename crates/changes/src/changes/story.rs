// `ccc changes --html --session`: the branch told as stories, the way a phone tells them. A story for each request
// sent to an agent - what was asked, the plan the agent gave, a card for each step whose edits the branch still
// holds with the reasons it gave, and its last word - then what no request explains, and what to check before it
// merges. A card holds a line or two and a few names; the changed lines wait behind a tap.
use super::{ChangedFile, ChangedFunction, ChangesReport, Coverage};
use crate::diff::{unquote, PATCH_ARGS, RAW_PATHS};
use crate::git::git;
use crate::prompts::Turn;
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const SCHEMA: &str = "ccc-story/1";
// the context a card's lines show around each change
const CONTEXT: &str = "--unified=2";
// the step cards one request's story holds; more steps than this share cards, neighbours with neighbours
const MAX_STEPS: usize = 8;
// the cards that tell what no request explains, a file each; the files past them share the last
const MAX_UNASKED: usize = 8;
// what one card names: files, the definitions in each, and the reasons given
const MAX_FILES: usize = 3;
const MAX_NAMES: usize = 3;
const MAX_WHYS: usize = 3;
// what the agent said, and what it was asked, cut at a sentence near this many characters
const MAX_SAID: usize = 280;
const MAX_ASK: usize = 500;
// a story's ring is named by the first words of its request
const MAX_TITLE: usize = 48;
// the changed lines behind one card's tap
pub(super) const MAX_PEEK: usize = 24;
// what the closing card lists
const MAX_SERVICES: usize = 6;
const MAX_TESTS: usize = 3;
const MAX_UNTESTED: usize = 3;
// a file git does not know yet is read whole, up to this size
const MAX_NEW_FILE: u64 = 200_000;
// what a story says when the harness, not a person, set it going and no request before it is in the window
const CARRIED_ON: &str = "The agent carried on from earlier work, after its conversation was compacted or a background task reported back.";

#[derive(Debug, Serialize)]
pub struct Stories {
    pub schema: &'static str,
    pub base: String,
    pub base_sha: String,
    pub head_sha: String,
    // told against the working tree rather than HEAD
    pub worktree: bool,
    pub changed_files: usize,
    pub stories: Vec<Story>,
}

#[derive(Debug, Serialize)]
pub struct Story {
    // ask | unasked | check
    pub kind: &'static str,
    // a few words for the ring it is picked by
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    // when the request was sent, epoch milliseconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    pub cards: Vec<Card>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Card {
    // what was asked
    Ask { text: String },
    // what the agent said it would do, before it did anything
    Plan { text: String },
    // one step: why, in the agent's words, and what it changed
    Change(Step),
    // the agent's last word
    Outcome { text: String },
    // why a story has no request behind it
    Note { text: String },
    // what to check before the branch merges
    Check(Check),
}

#[derive(Debug, Serialize)]
pub struct Step {
    // when the agent took it, epoch milliseconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    // the reasons its edits gave - each ccc edit's `intent` - in the order it gave them
    pub whys: Vec<String>,
    pub more_whys: usize,
    // what the agent said as it took the step
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    pub files: Vec<FileNote>,
    pub more_files: usize,
}

#[derive(Debug, Serialize)]
pub struct FileNote {
    pub path: String,
    // added | modified | deleted | renamed | copied | type_changed
    pub status: String,
    // its lines added and taken out, against the base
    pub plus: usize,
    pub minus: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
    // the definitions its change touches, the request's own first
    pub names: Vec<Name>,
    pub more_names: usize,
    // the first of its changed lines, behind the card's tap
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub peek: Vec<Line>,
}

#[derive(Debug, Serialize, Clone)]
pub struct Name {
    pub name: String,
    // a changed function's coverage, as the report labels it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
    // the head no longer has it
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub services: Vec<String>,
    pub more_services: usize,
    // the optimal tests to run, the quickest set that runs every change a test reaches
    pub tests: Vec<Optimal>,
    pub more_tests: usize,
    // the changed functions those tests run, of those that are not tests
    pub covered: usize,
    pub changed: usize,
    // the changed functions no test reaches
    pub untested: Vec<String>,
    pub more_untested: usize,
}

#[derive(Debug, Serialize)]
pub struct Optimal {
    pub test: String,
    pub file: String,
    pub kind: &'static str,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct Line {
    // ' ' context, '+' added, '-' removed, '~' the gap between two hunks
    pub k: char,
    // the line's number in the base, and in the head
    #[serde(skip_serializing_if = "Option::is_none")]
    pub o: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<usize>,
    pub t: String,
}

// one file's patch: its path in the head (or the base, for a file the branch took out) and its hunks
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FilePatch {
    pub path: String,
    pub old: Option<String>,
    pub binary: bool,
    pub hunks: Vec<Vec<Line>>,
}

// a step before it is told: when it was taken, what the agent said, the reasons its edits gave, the files they wrote
#[derive(Default)]
struct Draft<'r> {
    at: Option<u64>,
    said: Option<&'r str>,
    whys: Vec<&'r str>,
    files: Vec<&'r str>,
}

impl<'r> Draft<'r> {
    // another step told on the same card: its reasons and files after these, its time and words where these have none
    fn add(&mut self, other: Draft<'r>) {
        self.at = self.at.or(other.at);
        self.said = self.said.or(other.said);
        for w in other.whys {
            if !self.whys.contains(&w) {
                self.whys.push(w);
            }
        }
        for f in other.files {
            if !self.files.contains(&f) {
                self.files.push(f);
            }
        }
    }
}

pub fn story(root: &Path, report: &ChangesReport, worktree: bool) -> Result<Stories> {
    let patches = patches(root, report, worktree)?;
    let changed: BTreeMap<&str, &ChangedFile> = report.changed_files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut turns: Vec<&Turn> = report.turns.iter().collect();
    turns.sort_by_key(|t| t.epoch);

    // each request's steps the branch still holds, and every file they account for
    let mut steps: Vec<Vec<Draft>> = turns.iter().map(|t| drafts(t, &changed)).collect();
    let mut told: BTreeSet<&str> = steps.iter().flatten().flat_map(|d| d.files.iter().copied()).collect();
    // a file the report credits to a request though no step of it is seen writing it - a shell's write - is a
    // step of that request all the same
    for (t, own) in turns.iter().zip(steps.iter_mut()) {
        let unseen: Vec<&str> = report
            .changed_files
            .iter()
            .filter(|f| !told.contains(f.path.as_str()) && f.prompted_by.first().is_some_and(|p| p.turn == t.id))
            .map(|f| f.path.as_str())
            .collect();
        if !unseen.is_empty() {
            told.extend(unseen.iter().copied());
            own.push(Draft { files: unseen, ..Default::default() });
        }
    }

    // A turn the harness sent - a compacted conversation's summary, a background task's report - carries on the
    // latest request of its session, so its steps are told in that request's story. One with no request before
    // it in the window is a story of its own.
    let mut asks: Vec<(&Turn, Vec<&Turn>, Vec<Draft>)> = Vec::new();
    for (t, own) in turns.iter().copied().zip(steps) {
        let on = asks.iter().rposition(|(head, ..)| head.session == t.session && head.agent == t.agent).filter(|_| t.resumes);
        match on {
            Some(i) => {
                asks[i].1.push(t);
                asks[i].2.extend(own);
            }
            None => asks.push((t, vec![t], own)),
        }
    }

    let mut stories: Vec<Story> = Vec::new();
    for (head, members, own) in asks {
        // a question, or edits the branch no longer holds: nothing of it to tell
        if own.is_empty() {
            continue;
        }
        let ids: Vec<&str> = members.iter().map(|t| t.id.as_str()).collect();
        let (title, mut cards) = if head.resumes {
            ("Carried on".to_string(), vec![Card::Note { text: CARRIED_ON.into() }])
        } else {
            let title = brief(head.prompt.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""), MAX_TITLE);
            let mut cards = vec![Card::Ask { text: brief(&head.prompt, MAX_ASK) }];
            if let Some(plan) = head.plan() {
                cards.push(Card::Plan { text: brief(plan, MAX_SAID) });
            }
            (title, cards)
        };
        cards.extend(fit(own, MAX_STEPS).into_iter().map(|d| Card::Change(step(report, &patches, &changed, d, &ids))));
        // the last word said, by whichever turn of it spoke last
        if let Some(last) = members.iter().rev().find_map(|t| t.outcome()) {
            cards.push(Card::Outcome { text: brief(last, MAX_SAID) });
        }
        stories.push(Story {
            kind: "ask",
            title,
            agent: Some(head.agent.clone()),
            model: members.iter().rev().find_map(|t| t.model.clone()),
            at: u64::try_from(head.epoch).ok().map(|s| s * 1000),
            cards,
        });
    }

    // what no request explains, a file a card
    let rest: Vec<&str> = report.changed_files.iter().map(|f| f.path.as_str()).filter(|p| !told.contains(p)).collect();
    if !rest.is_empty() {
        let (title, note) = if report.turns.is_empty() {
            ("The change", "No request to an agent was found for this branch, so here is what changed, file by file.")
        } else {
            ("No request", "No request sent to an agent explains these changes.")
        };
        let (each, shared) = rest.split_at(if rest.len() > MAX_UNASKED { MAX_UNASKED - 1 } else { rest.len() });
        let mut drafts: Vec<Draft> = each.iter().map(|&f| Draft { files: vec![f], ..Default::default() }).collect();
        if !shared.is_empty() {
            drafts.push(Draft { files: shared.to_vec(), ..Default::default() });
        }
        let mut cards = vec![Card::Note { text: note.into() }];
        cards.extend(drafts.into_iter().map(|d| Card::Change(step(report, &patches, &changed, d, &[]))));
        stories.push(Story { kind: "unasked", title: title.into(), agent: None, model: None, at: None, cards });
    }

    // and what to check before it merges
    let m = &report.minimal_tests;
    stories.push(Story {
        kind: "check",
        title: "Before you merge".into(),
        agent: None,
        model: None,
        at: None,
        cards: vec![Card::Check(Check {
            services: report.services_to_test.iter().take(MAX_SERVICES).cloned().collect(),
            more_services: report.services_to_test.len().saturating_sub(MAX_SERVICES),
            tests: m.tests.iter().take(MAX_TESTS).map(|t| Optimal { test: t.test.clone(), file: t.file.clone(), kind: t.kind }).collect(),
            more_tests: m.tests.len().saturating_sub(MAX_TESTS),
            covered: m.functions,
            changed: m.changed,
            untested: report.untested.iter().take(MAX_UNTESTED).map(|f| f.function.clone()).collect(),
            more_untested: report.untested.len().saturating_sub(MAX_UNTESTED),
        })],
    });

    Ok(Stories {
        schema: SCHEMA,
        base: report.base.clone(),
        base_sha: report.base_sha.clone(),
        head_sha: report.head_sha.clone(),
        worktree,
        changed_files: report.changed_files.len(),
        stories,
    })
}

// A request's steps: each beat whose writes the branch still holds, with what the agent said and the reasons its
// edits gave. The first beat's words are a request's plan, told on a card of their own - but not a turn the
// harness sent, whose story is another's. An agent whose transcript tells no steps - copilot's - has the files it
// edited stand for one.
fn drafts<'r>(t: &'r Turn, changed: &BTreeMap<&'r str, &'r ChangedFile>) -> Vec<Draft<'r>> {
    let planned = !t.resumes && t.plan().is_some();
    let mut out: Vec<Draft> = Vec::new();
    for (i, b) in t.beats.iter().enumerate() {
        let mut d = Draft { at: Some(b.at).filter(|&a| a > 0), ..Default::default() };
        if i > 0 || !planned {
            d.said = Some(b.text.as_str()).filter(|s| !s.trim().is_empty());
        }
        for w in &b.wrote {
            let Some((&path, _)) = changed.get_key_value(w.path.as_str()) else { continue };
            d.add(Draft { files: vec![path], whys: w.why.as_deref().into_iter().collect(), ..Default::default() });
        }
        if !d.files.is_empty() {
            out.push(d);
        }
    }
    if out.is_empty() {
        let mut d = Draft { at: u64::try_from(t.epoch).ok().map(|s| s * 1000), ..Default::default() };
        for e in &t.edits {
            if let Some((&path, _)) = changed.get_key_value(e.path.as_str()) {
                d.add(Draft { files: vec![path], ..Default::default() });
            }
        }
        if !d.files.is_empty() {
            out.push(d);
        }
    }
    out
}

// steps past `most` share cards, neighbours with neighbours, so a story keeps its order and a length a person
// will watch
fn fit(drafts: Vec<Draft>, most: usize) -> Vec<Draft> {
    if drafts.len() <= most {
        return drafts;
    }
    let per = drafts.len().div_ceil(most);
    let mut out: Vec<Draft> = Vec::new();
    for (i, d) in drafts.into_iter().enumerate() {
        match out.last_mut() {
            Some(last) if i % per != 0 => last.add(d),
            _ => out.push(d),
        }
    }
    out
}

// a step as its card tells it: the reasons first, what the agent said, and each file with what changed in it
fn step(
    report: &ChangesReport,
    patches: &BTreeMap<String, FilePatch>,
    changed: &BTreeMap<&str, &ChangedFile>,
    d: Draft,
    turns: &[&str],
) -> Step {
    let mut room = MAX_PEEK;
    let shown = d.files.len().min(MAX_FILES);
    let files = d
        .files
        .iter()
        .take(MAX_FILES)
        .enumerate()
        .map(|(i, &path)| {
            let patch = patches.get(path);
            let count = |k: char| patch.map_or(0, |p| p.hunks.iter().flatten().filter(|l| l.k == k).count());
            // an even share of the room still left, so a long first file leaves the last its lines
            let peek = peek(patch, room / (shown - i));
            room -= peek.len();
            let (names, more_names) = names(report, path, turns);
            FileNote {
                path: path.to_string(),
                status: changed.get(path).map_or_else(|| "modified".to_string(), |f| f.status.clone()),
                plus: count('+'),
                minus: count('-'),
                binary: patch.is_some_and(|p| p.binary),
                names,
                more_names,
                peek,
            }
        })
        .collect();
    Step {
        at: d.at,
        whys: d.whys.iter().take(MAX_WHYS).map(|w| w.to_string()).collect(),
        more_whys: d.whys.len().saturating_sub(MAX_WHYS),
        said: d.said.map(|s| brief(s, MAX_SAID)),
        more_files: d.files.len().saturating_sub(MAX_FILES),
        files,
    }
}

// the first of a file's changed lines, up to `room`, a gap marking where one hunk ends and the next begins
pub(super) fn peek(patch: Option<&FilePatch>, room: usize) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for hunk in patch.map(|p| p.hunks.as_slice()).unwrap_or_default() {
        // a hunk shown as far as its first change at least, or not at all: context alone tells nothing
        let gap = usize::from(!out.is_empty());
        let first = hunk.iter().position(|l| l.k != ' ').unwrap_or(0);
        if out.len() + gap + first + 1 > room {
            break;
        }
        if gap > 0 {
            out.push(Line { k: '~', o: None, n: None, t: String::new() });
        }
        let left = room - out.len();
        out.extend(hunk.iter().take(left).cloned());
    }
    out
}

// the definitions a file's change touches - its functions, the request's own first and tests last, then its types
// and constants, then what the head took out - each function with how it is covered
fn names(report: &ChangesReport, path: &str, turns: &[&str]) -> (Vec<Name>, usize) {
    let mut fns: Vec<&ChangedFunction> = report.changed_functions.iter().filter(|f| f.file == path).collect();
    let own = |f: &ChangedFunction| f.prompted_by.iter().any(|p| turns.contains(&p.turn.as_str()));
    fns.sort_by_key(|f| (!turns.is_empty() && !own(f), f.coverage == Coverage::Test));
    let mut all: Vec<Name> =
        fns.iter().map(|f| Name { name: f.function.clone(), coverage: Some(f.coverage), removed: false }).collect();
    let defs = || report.changed_definitions.iter().filter(|d| d.file == path);
    all.extend(defs().filter(|d| !d.removed).map(|d| Name { name: d.name.clone(), coverage: None, removed: false }));
    all.extend(
        report
            .deleted_functions
            .iter()
            .filter(|f| f.file == path)
            .map(|f| Name { name: f.function.clone(), coverage: None, removed: true }),
    );
    all.extend(defs().filter(|d| d.removed).map(|d| Name { name: d.name.clone(), coverage: None, removed: true }));
    let more = all.len().saturating_sub(MAX_NAMES);
    all.truncate(MAX_NAMES);
    (all, more)
}

// every changed file's patch by its path: git's diff against the base, and a file git does not know yet read whole
fn patches(root: &Path, report: &ChangesReport, worktree: bool) -> Result<BTreeMap<String, FilePatch>> {
    let mut args: Vec<&str> = RAW_PATHS.to_vec();
    args.extend(["diff", "--relative", CONTEXT, "-M"]);
    args.extend(PATCH_ARGS);
    args.push(&report.base_sha);
    if !worktree {
        args.push(&report.head_sha);
    }
    let mut by_path: BTreeMap<String, FilePatch> =
        parse_patch(&git(root, &args)?).into_iter().map(|p| (p.path.clone(), p)).collect();
    for f in &report.changed_files {
        by_path.entry(f.path.clone()).or_insert_with(|| whole_file(root, &f.path));
    }
    Ok(by_path)
}

// text cut near `most` characters: at a sentence's end where one ends far enough in, else at a word, marked so
pub(super) fn brief(text: &str, most: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= most {
        return text.to_string();
    }
    let cut: String = text.chars().take(most).collect();
    if let Some(end) = cut.rfind(". ").filter(|&i| i >= most / 3) {
        return cut[..=end].to_string();
    }
    let word = cut.rfind(char::is_whitespace).map_or(cut.as_str(), |i| &cut[..i]);
    format!("{}…", word.trim_end_matches([',', ';', ':', '-', ' ']))
}

// a file git has not seen, as one hunk of added lines - or nothing to show, where it cannot be read as text
fn whole_file(root: &Path, rel: &str) -> FilePatch {
    let path = root.join(rel);
    let text = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.len() <= MAX_NEW_FILE)
        .and_then(|_| std::fs::read_to_string(&path).ok());
    let Some(text) = text else {
        return FilePatch { path: rel.to_string(), binary: path.is_file(), ..Default::default() };
    };
    let lines: Vec<Line> =
        text.lines().enumerate().map(|(i, t)| Line { k: '+', o: None, n: Some(i + 1), t: t.to_string() }).collect();
    FilePatch { path: rel.to_string(), hunks: if lines.is_empty() { Vec::new() } else { vec![lines] }, ..Default::default() }
}

// A unified patch read file by file and hunk by hunk. A hunk's lines are counted off its header, so a line
// that only looks like a header (an added `++ x` printed as `+++ x`) is read as the line it is.
pub(super) fn parse_patch(diff: &str) -> Vec<FilePatch> {
    let mut out: Vec<FilePatch> = Vec::new();
    let (mut o, mut n, mut old_left, mut new_left) = (0usize, 0usize, 0usize, 0usize);
    for raw in diff.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if old_left > 0 || new_left > 0 {
            let Some(hunk) = out.last_mut().and_then(|f| f.hunks.last_mut()) else { break };
            let (k, t) = match raw.chars().next() {
                Some(c @ ('+' | '-' | ' ' | '\\')) => (c, raw[1..].to_string()),
                _ => (' ', raw.to_string()),
            };
            match k {
                '+' => {
                    hunk.push(Line { k, o: None, n: Some(n), t });
                    n += 1;
                    new_left = new_left.saturating_sub(1);
                }
                '-' => {
                    hunk.push(Line { k, o: Some(o), n: None, t });
                    o += 1;
                    old_left = old_left.saturating_sub(1);
                }
                // `\ No newline at end of file`
                '\\' => {}
                _ => {
                    hunk.push(Line { k: ' ', o: Some(o), n: Some(n), t });
                    o += 1;
                    n += 1;
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
            }
            continue;
        }
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            // the head's path, until the `+++` line says it plainly
            let path = rest.rfind(" b/").map(|i| unquote(&rest[i + 3..])).unwrap_or_default();
            out.push(FilePatch { path, ..Default::default() });
            continue;
        }
        let Some(file) = out.last_mut() else { continue };
        if let Some(p) = raw.strip_prefix("--- ") {
            file.old = side(p, "a/");
        } else if let Some(p) = raw.strip_prefix("+++ ") {
            // a file the branch took out goes by its base path
            if let Some(path) = side(p, "b/").or_else(|| file.old.clone()) {
                file.path = path;
            }
        } else if let Some(p) = raw.strip_prefix("rename from ") {
            file.old = Some(unquote(p));
        } else if let Some(p) = raw.strip_prefix("rename to ") {
            file.path = unquote(p);
        } else if raw.starts_with("Binary files ") {
            file.binary = true;
        } else if let Some(h) = raw.strip_prefix("@@ -") {
            let Some((old, new)) = h.split_once(" +") else { continue };
            let new = new.split(" @@").next().unwrap_or("");
            let range = |r: &str| -> (usize, usize) {
                let (start, len) = r.split_once(',').unwrap_or((r, "1"));
                (start.parse().unwrap_or(0), len.parse().unwrap_or(0))
            };
            (o, old_left) = range(old);
            (n, new_left) = range(new);
            file.hunks.push(Vec::new());
        }
    }
    out
}

// a `---`/`+++` line's path without its prefix - `None` for `/dev/null`
fn side(p: &str, prefix: &str) -> Option<String> {
    let p = unquote(p.trim_end_matches('\t'));
    if p == "/dev/null" {
        return None;
    }
    Some(p.strip_prefix(prefix).unwrap_or(&p).to_string())
}
