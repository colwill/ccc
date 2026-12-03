use super::{EVENT_DIFF_LINES, EVENT_FILES, LOOK_SITES};
use crate::edit;
use crate::extract;
use crate::languages::Language;
use crate::model::FileCache;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// a function's name line, then the first and last lines of its span
type Span = (usize, usize, usize);
// a function on one side of a change: owner, name, and which of that name
// it is counting from the top - how the same function pairs up across it
type Key = (Option<String>, String, usize);

// One function an edit step touched, as each side of the step defines it.
#[derive(Debug, Clone, PartialEq)]
pub struct Touched {
    pub file: String,
    pub name: String,
    pub owner: Option<String>,
    // added | modified | removed
    pub change: &'static str,
    pub before: Option<Span>,
    pub after: Option<Span>,
    // the lines the step moved on each side, kept inside the function; a
    // side the function is missing from keeps where the change lands there
    pub lines_before: Vec<(usize, usize)>,
    pub lines_after: Vec<(usize, usize)>,
    // only its layout moved - whitespace, a wrapped line - so nothing it does changed
    pub whitespace: bool,
}

impl Touched {
    fn json(&self) -> Value {
        let span = |s: Option<Span>| s.map(|(line, start, end)| json!({"line": line, "start": start, "end": end}));
        json!({
            "file": self.file,
            "name": self.name,
            "owner": self.owner,
            "change": self.change,
            "before": span(self.before),
            "after": span(self.after),
            "lines_before": self.lines_before,
            "lines_after": self.lines_after,
            "whitespace": self.whitespace,
        })
    }

    // does this function's span hold the other's, on a side both are on
    fn holds(&self, other: &Touched) -> bool {
        let inside = |a: Option<Span>, b: Option<Span>| match (a, b) {
            (Some((_, s0, e0)), Some((_, s1, e1))) => (s0, e0) != (s1, e1) && s0 <= s1 && e1 <= e0,
            _ => false,
        };
        self.file == other.file && (inside(self.after, other.after) || inside(self.before, other.before))
    }
}

// Where on the diagram a step happened: inside one function, across one
// file, or wider - the level a snapshot of the step is drawn at.
#[derive(Debug, Clone, PartialEq)]
pub enum Focus {
    Flow(Touched),
    Code(String),
    Overview,
    // nothing the map draws - documentation, config
    Nowhere,
}

impl Focus {
    fn json(&self) -> Value {
        match self {
            Focus::Flow(t) => {
                let mut v = t.json();
                v["level"] = json!("flow");
                v
            }
            Focus::Code(file) => json!({"level": "code", "file": file}),
            Focus::Overview => json!({"level": "overview"}),
            Focus::Nowhere => Value::Null,
        }
    }
}

// one step of an edit as the visualiser's timeline holds it
pub struct Event {
    pub json: Value,
    pub focus: Focus,
}

// One edit step as the timeline shows it: each file it moved with its diff, the functions it touched,
// and the level to look at it on. `lang_of` gives a file's language, none for one the map does not read.
pub fn event(
    seq: u64,
    at_ms: u64,
    tool: &str,
    step: &edit::Activity,
    lang_of: impl Fn(&str) -> Option<Language>,
) -> Event {
    let mut files = Vec::new();
    let mut funcs: Vec<Touched> = Vec::new();
    // each file the map reads, and whether only its layout moved
    let mut mapped: Vec<(&str, bool)> = Vec::new();
    for fc in step.files.iter().take(EVENT_FILES) {
        let (before, after) = (fc.before.as_deref(), fc.after.as_deref());
        let layout = layout_only(before, after);
        let hunks = edit::hunks(before, after);
        let mut diff = edit::unified(&fc.path, before, after);
        let cut = diff.len() > EVENT_DIFF_LINES;
        diff.truncate(EVENT_DIFF_LINES);
        files.push(json!({
            "path": fc.path,
            "change": match (before, after) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "modified",
            },
            "added": hunks.iter().map(|h| h.after.1).sum::<usize>(),
            "removed": hunks.iter().map(|h| h.before.1).sum::<usize>(),
            "hunks": hunks
                .iter()
                .map(|h| json!({"before": [h.before.0, h.before.1], "after": [h.after.0, h.after.1]}))
                .collect::<Vec<_>>(),
            "diff": diff,
            "diff_truncated": cut,
            "whitespace": layout,
        }));
        if let Some(lang) = lang_of(&fc.path) {
            mapped.push((&fc.path, layout));
            funcs.extend(touched(lang, &fc.path, before, after));
        }
    }
    // a step is seen where it changed what the code does - unless layout is
    // all it changed
    let all_layout = step.files.iter().all(|f| layout_only(f.before.as_deref(), f.after.as_deref()));
    let real: Vec<&Touched> = funcs.iter().filter(|t| all_layout || !t.whitespace).collect();
    let at: Vec<&str> = mapped.iter().filter(|(_, l)| all_layout || !l).map(|(p, _)| *p).collect();
    // a change inside a nested function touches the one holding it too; the
    // innermost is where it happened
    let inner: Vec<&Touched> = real.iter().copied().filter(|t| !real.iter().any(|o| t.holds(o))).collect();
    let focus = match (inner.as_slice(), at.as_slice()) {
        ([one], _) => Focus::Flow((*one).clone()),
        (_, [file]) => Focus::Code(file.to_string()),
        (_, []) => Focus::Nowhere,
        _ => Focus::Overview,
    };
    let json = json!({
        "seq": seq,
        "at": at_ms,
        "tool": tool,
        // a change made by hand has no changeset
        "changeset": (!step.changeset.is_empty()).then_some(&step.changeset),
        "status": step.status,
        // who made it - an agent through the edit tools, or a person by hand
        "by": if step.status == "edited" { "human" } else { "agent" },
        // why, a terse line per staging call that gave one
        "intent": step.intent,
        // which side of the step the files hold now
        "on_disk": if matches!(step.status, "applied" | "reverted" | "edited") { "after" } else { "before" },
        "ops": step.ops,
        "files": files,
        "files_total": step.files.len(),
        // nothing but layout moved - whitespace, wrapped lines
        "whitespace": all_layout && !step.files.is_empty(),
        "functions": funcs.iter().map(Touched::json).collect::<Vec<_>>(),
        "focus": focus.json(),
    });
    Event { json, focus }
}

// The functions one file's change touched. Each side is read again with the
// map's own extractor, so what it pairs up is what the diagram draws.
pub fn touched(lang: Language, file: &str, before: Option<&str>, after: Option<&str>) -> Vec<Touched> {
    let hunks = edit::hunks(before, after);
    if hunks.is_empty() {
        return Vec::new();
    }
    let (was, now) = (defined(lang, before), defined(lang, after));
    let keys: BTreeSet<&Key> = was.keys().chain(now.keys()).collect();
    let overlaps = |r: (usize, usize), s: Span| r.0 <= s.2 && s.1 <= r.1;
    // a range kept inside a span - or, on a side the function is missing
    // from, kept as it is
    let clip = |r: (usize, usize), s: Option<Span>| match s {
        Some((_, lo, hi)) => (r.0.clamp(lo, hi), r.1.clamp(lo, hi)),
        None => r,
    };
    let mut out: Vec<Touched> = Vec::new();
    for key in keys {
        let (b, a) = (was.get(key).copied(), now.get(key).copied());
        // a run of lines touches a function when it moves lines inside it
        let hits: Vec<&edit::Hunk> = hunks
            .iter()
            .filter(|h| {
                b.is_some_and(|s| h.before.1 > 0 && overlaps(edit::Hunk::span(h.before), s))
                    || a.is_some_and(|s| h.after.1 > 0 && overlaps(edit::Hunk::span(h.after), s))
            })
            .collect();
        let change = match (b, a) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            _ if hits.is_empty() => continue,
            _ => "modified",
        };
        let mut lines_before: Vec<(usize, usize)> =
            hits.iter().map(|h| clip(edit::Hunk::span(h.before), b)).collect();
        let mut lines_after: Vec<(usize, usize)> = hits.iter().map(|h| clip(edit::Hunk::span(h.after), a)).collect();
        lines_before.dedup();
        lines_after.dedup();
        let whitespace = match (before, b, after, a) {
            (Some(was), Some(sb), Some(now), Some(sa)) => without_layout(&lines_of(was, sb)) == without_layout(&lines_of(now, sa)),
            _ => false,
        };
        out.push(Touched {
            file: file.to_string(),
            name: key.1.clone(),
            owner: key.0.clone(),
            change,
            before: b,
            after: a,
            lines_before,
            lines_after,
            whitespace,
        });
    }
    out.sort_by_key(|t| (t.after.or(t.before).map(|s| s.1), t.name.clone()));
    out
}

// Text with its layout taken out - whitespace, and the trailing comma a
// formatter adds when it wraps a list - so a reflowed function reads the same.
fn without_layout(text: &str) -> String {
    let mut out: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    for close in [")", "]", "}"] {
        out = out.replace(&format!(",{close}"), close);
    }
    out
}

// the lines of `src` a function's span covers
fn lines_of(src: &str, (_, start, end): Span) -> String {
    src.lines()
        .skip(start.saturating_sub(1))
        .take((end + 1).saturating_sub(start))
        .collect::<Vec<_>>()
        .join("\n")
}

// two sides of a file that differ only in layout
fn layout_only(before: Option<&str>, after: Option<&str>) -> bool {
    matches!((before, after), (Some(b), Some(a)) if without_layout(b) == without_layout(a))
}

// every function one text defines, keyed to pair up across a change
fn defined(lang: Language, src: Option<&str>) -> BTreeMap<Key, Span> {
    let Some(read) = src.and_then(|s| extract::extract(lang, s)) else {
        return BTreeMap::new();
    };
    let mut seen: BTreeMap<(Option<String>, String), usize> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for f in read.funcs {
        let n = seen.entry((f.owner.clone(), f.name.clone())).or_default();
        out.insert((f.owner, f.name, *n), (f.line, f.start_line, f.end_line));
        *n += 1;
    }
    out
}

// An agent's look through a read tool as a timeline step: the files and functions its answer named,
// seen at its main sites. `sites`: (file, line - none for a whole file, main) in the answer's order.
pub fn look(at_ms: u64, tool: &str, what: &str, sites: &[(String, usize, bool)], caches: &[FileCache]) -> Option<Event> {
    let mut files: Vec<&str> = Vec::new();
    let mut funcs: Vec<(Touched, bool)> = Vec::new();
    let mut main_files: Vec<&str> = Vec::new();
    for (path, line, main) in sites.iter().take(LOOK_SITES) {
        let Some(c) = caches.iter().find(|c| crate::paths::path_str(&c.rel_path) == *path) else {
            continue;
        };
        if !files.contains(&path.as_str()) {
            files.push(path);
        }
        if *main && !main_files.contains(&path.as_str()) {
            main_files.push(path);
        }
        let line = *line;
        let holding = c
            .funcs
            .iter()
            .filter(|f| line > 0 && f.start_line <= line && line <= f.end_line)
            .min_by_key(|f| f.end_line - f.start_line);
        let Some(f) = holding else {
            continue;
        };
        let span = (f.line, f.start_line, f.end_line);
        match funcs.iter_mut().find(|(t, _)| t.file == *path && t.after == Some(span) && t.name == f.name) {
            Some((t, m)) => {
                *m |= *main;
                if !t.lines_after.contains(&(line, line)) {
                    t.lines_after.push((line, line));
                }
            }
            None => funcs.push((
                Touched {
                    file: path.clone(),
                    name: f.name.clone(),
                    owner: f.owner.clone(),
                    change: "inspect",
                    before: None,
                    after: Some(span),
                    lines_before: Vec::new(),
                    lines_after: vec![(line, line)],
                    whitespace: false,
                },
                *main,
            )),
        }
    }
    if files.is_empty() {
        return None;
    }
    let main_funcs: Vec<&Touched> = funcs.iter().filter(|(_, m)| *m).map(|(t, _)| t).collect();
    let at = if main_files.is_empty() { &files } else { &main_files };
    let focus = match (main_funcs.as_slice(), at.as_slice()) {
        ([one], _) => Focus::Flow((*one).clone()),
        (_, [file]) => Focus::Code(file.to_string()),
        _ => Focus::Overview,
    };
    // what it asked, in a line - the timeline's label for it
    let asked = format!("{tool} {what}").trim().to_string();
    let json = json!({
        "seq": 0,
        "at": at_ms,
        "tool": tool,
        "changeset": Value::Null,
        "status": "inspect",
        "by": "agent",
        "intent": [asked],
        "on_disk": "after",
        "ops": [],
        "files": files
            .iter()
            .map(|p| json!({"path": p, "change": "inspect", "added": 0, "removed": 0, "hunks": [], "diff": [], "diff_truncated": false, "whitespace": false}))
            .collect::<Vec<_>>(),
        "files_total": files.len(),
        "whitespace": false,
        "functions": funcs.iter().map(|(t, _)| t.json()).collect::<Vec<_>>(),
        "focus": focus.json(),
    });
    Some(Event { json, focus })
}
