use crate::edit;
use crate::extract;
use crate::languages::Language;
use serde_json::{json, Value};
use tree_sitter::{Node, Parser};

// a step that splits into more parts than this is shown whole - a rename
// across the project, a file written end to end
const MAX_PARTS: usize = 40;

// One part of an edit step: the definition it adds, changes or removes, or
// the imports or other code it moves - and where it sits among its step's parts.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    // function | type | const | imports | code | file
    pub kind: &'static str,
    pub name: Option<String>,
    pub owner: Option<String>,
    // added | modified | removed
    pub change: &'static str,
    pub index: usize,
    pub of: usize,
}

impl Part {
    pub fn json(&self) -> Value {
        json!({
            "kind": self.kind,
            "name": self.name,
            "owner": self.owner,
            "change": self.change,
            "index": self.index,
            "of": self.of,
        })
    }
}

// An edit step as its parts - imports, then adds, changes, removes - or whole if it splits no further.
// Each part starts from the file as the last one left it, so a replay builds it one definition at a time.
pub fn split(step: &edit::Activity, lang_of: impl Fn(&str) -> Option<Language>) -> Vec<(edit::Activity, Option<Part>)> {
    let mut parts: Vec<(edit::FileText, Label)> = Vec::new();
    for fc in &step.files {
        let links = match (lang_of(&fc.path), fc.after.as_deref()) {
            (Some(lang), Some(after)) => chain(lang, fc.before.as_deref(), after),
            _ => None,
        };
        match links {
            Some(links) => parts.extend(links.into_iter().map(|(before, after, label)| {
                (edit::FileText { path: fc.path.clone(), before, after: Some(after) }, label)
            })),
            None => parts.push((fc.clone(), Label::file(fc))),
        }
    }
    if parts.len() < 2 || parts.len() > MAX_PARTS {
        return vec![(step.clone(), None)];
    }
    let of = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(index, (file, l))| {
            let part = Part { kind: l.kind, name: l.name, owner: l.owner, change: l.change, index, of };
            (edit::Activity { files: vec![file], ..step.clone() }, Some(part))
        })
        .collect()
}

// what a part is about, before it is numbered
#[derive(Debug, Clone, PartialEq)]
struct Label {
    kind: &'static str,
    owner: Option<String>,
    name: Option<String>,
    change: &'static str,
}

impl Label {
    fn of(d: &Def, change: &'static str) -> Label {
        Label { kind: d.kind, owner: d.owner.clone(), name: Some(d.name.clone()), change }
    }

    fn bare(kind: &'static str, change: &'static str) -> Label {
        Label { kind, owner: None, name: None, change }
    }

    // a file taken whole - one the map does not read, or a change that will not split
    fn file(fc: &edit::FileText) -> Label {
        let change = match (&fc.before, &fc.after) {
            (None, _) => "added",
            (_, None) => "removed",
            _ => "modified",
        };
        Label::bare("file", change)
    }

    // imports first, then what a step adds, changes and removes, then the rest
    fn rank(&self) -> u8 {
        match (self.kind, self.change) {
            ("imports", _) => 0,
            ("code", _) => 4,
            (_, "added") => 1,
            (_, "modified") => 2,
            _ => 3,
        }
    }

    // one part: every run of a definition's change, and all imports or other code together
    fn joins(&self, o: &Label) -> bool {
        self.kind == o.kind
            && (matches!(self.kind, "imports" | "code") || (self.owner == o.owner && self.name == o.name && self.change == o.change))
    }
}

// a definition one side of a change holds, and the lines it spans, 1-based
struct Def {
    kind: &'static str,
    owner: Option<String>,
    name: String,
    start: usize,
    end: usize,
}

// one side of a file's change, as the splitter reads it
struct Side<'s> {
    // each line with its ending, so the text comes back exactly
    lines: Vec<&'s str>,
    tree: Option<tree_sitter::Tree>,
    defs: Vec<Def>,
    imports: Vec<usize>,
}

impl<'s> Side<'s> {
    fn read(lang: Language, src: &'s str) -> Side<'s> {
        let mut parser = Parser::new();
        let tree = parser.set_language(&lang.ts_language()).ok().and_then(|_| parser.parse(src, None));
        let mut defs = Vec::new();
        let mut imports = Vec::new();
        // every definition, `ccc:skip` or not - a part is about the text
        if let Some(read) = extract::extract_with(lang, src, false) {
            let span = |line: usize| {
                let node = tree.as_ref().and_then(|t| outer_at(t.root_node(), line.saturating_sub(1)));
                node.map_or((line, line), |n| (n.start_position().row + 1, end_row(n) + 1))
            };
            for f in read.funcs {
                defs.push(Def { kind: "function", owner: f.owner, name: f.name, start: f.start_line, end: f.end_line });
            }
            for t in read.types {
                let (start, end) = span(t.line);
                defs.push(Def { kind: "type", owner: None, name: t.name, start, end });
            }
            for c in read.consts {
                let (start, end) = span(c.line);
                defs.push(Def { kind: "const", owner: None, name: c.name, start, end });
            }
            imports = read.imports.iter().map(|i| i.line).collect();
        }
        Side { lines: src.split_inclusive('\n').collect(), tree, defs, imports }
    }

    // a line as the diff compared it, without its ending
    fn text(&self, i: usize) -> &str {
        let l = self.lines[i];
        let l = l.strip_suffix('\n').unwrap_or(l);
        l.strip_suffix('\r').unwrap_or(l)
    }

    // the innermost function holding every one of `rows` (0-based, end exclusive)
    fn function_holding(&self, rows: (usize, usize)) -> Option<&Def> {
        let (s, e) = (rows.0 + 1, rows.1);
        self.defs
            .iter()
            .filter(|d| d.kind == "function" && d.start <= s && e <= d.end)
            .min_by_key(|d| d.end - d.start)
    }

    // how many definitions `rows` cut through, rather than hold whole or sit inside
    fn cuts(&self, rows: (usize, usize)) -> usize {
        let (s, e) = (rows.0 + 1, rows.1);
        let inside = |d: &&Def| (s <= d.start && d.end <= e) || (d.start <= s && e <= d.end);
        self.defs.iter().filter(|d| d.start <= e && s <= d.end).filter(|d| !inside(d)).count()
    }

    // What `rows` are about: the outermost definition they hold whole, the
    // imports among them, or else the definition they sit inside.
    fn label(&self, rows: (usize, usize), change: &'static str) -> Label {
        let (s, e) = (rows.0 + 1, rows.1);
        let whole = self
            .defs
            .iter()
            .filter(|d| s <= d.start && d.end <= e)
            .max_by_key(|d| (d.end - d.start, std::cmp::Reverse(d.start)));
        if let Some(d) = whole {
            return Label::of(d, change);
        }
        if self.imports.iter().any(|&l| s <= l && l <= e) {
            return Label::bare("imports", change);
        }
        match self.defs.iter().filter(|d| d.start <= s && e <= d.end).min_by_key(|d| d.end - d.start) {
            Some(d) => Label::of(d, "modified"),
            None => Label::bare("code", change),
        }
    }

    // `rows` cut into pieces where each next definition's lead (comment, attribute) begins.
    // None unless the rows hold only whole nodes of one parent, so no piece leaves a brace open.
    fn pieces(&self, rows: (usize, usize)) -> Option<Vec<(usize, usize)>> {
        let tree = self.tree.as_ref()?;
        let mut nodes = Vec::new();
        within(tree.root_node(), rows, &mut nodes);
        let parent = nodes.first()?.parent();
        if nodes.iter().any(|n| n.parent() != parent) {
            return None;
        }
        let held = |r: usize| nodes.iter().any(|n| n.start_position().row <= r && r <= end_row(*n));
        if (rows.0..rows.1).any(|r| !self.lines[r].trim().is_empty() && !held(r)) {
            return None;
        }
        let lead = |n: &Node| {
            !n.is_named() || n.kind().contains("comment") || n.kind().contains("attribute") || n.kind() == "decorator"
        };
        let mut cuts = vec![rows.0];
        let mut last: Option<usize> = None;
        for n in nodes.iter().filter(|n| !lead(n)) {
            let (start, end) = (n.start_position().row, end_row(*n));
            if let Some(prev) = last.filter(|&prev| start > prev) {
                cuts.push(prev + 1);
            }
            last = Some(last.map_or(end, |prev| prev.max(end)));
        }
        cuts.push(rows.1);
        Some(cuts.windows(2).map(|w| (w[0], w[1])).filter(|w| w.0 < w.1).collect())
    }
}

// the last row a node holds - one ending at a line's start ended on the row before
fn end_row(n: Node) -> usize {
    let (s, e) = (n.start_position(), n.end_position());
    if e.column == 0 && e.row > s.row {
        e.row - 1
    } else {
        e.row
    }
}

// the outermost node that starts on `row`
fn outer_at(node: Node<'_>, row: usize) -> Option<Node<'_>> {
    let mut cur = node.walk();
    let kids: Vec<Node> = node.children(&mut cur).collect();
    for child in kids {
        let start = child.start_position().row;
        if start == row {
            return Some(child);
        }
        if start < row && row <= end_row(child) {
            return outer_at(child, row);
        }
    }
    None
}

// the outermost nodes lying wholly inside `rows`, in order
fn within<'t>(node: Node<'t>, rows: (usize, usize), out: &mut Vec<Node<'t>>) {
    let mut cur = node.walk();
    let kids: Vec<Node> = node.children(&mut cur).collect();
    for child in kids {
        let (s, e) = (child.start_position().row, end_row(child));
        if e < rows.0 || s >= rows.1 {
            continue;
        }
        if rows.0 <= s && e < rows.1 {
            out.push(child);
        } else {
            within(child, rows, out);
        }
    }
}

// one run of a change: lines `b` of the before side give way to lines `a` of
// the after side, both 0-based and end exclusive
#[derive(Debug, Clone, Copy)]
struct Run {
    b: (usize, usize),
    a: (usize, usize),
}

// An add-only or take-only run, slid along repeating lines to where it cuts the fewest definitions
// within `lo`..`hi`, so a function added after another reads as itself, not the last one's closing brace.
fn slide(r: Run, was: &Side, now: &Side, lo: (usize, usize), hi: (usize, usize)) -> Run {
    let adds = r.b.0 == r.b.1;
    if adds == (r.a.0 == r.a.1) {
        return r;
    }
    let (side, (s, e), lo, hi) = if adds { (now, r.a, lo.1, hi.1) } else { (was, r.b, lo.0, hi.0) };
    let mut shifts = vec![0isize];
    let mut k = 1;
    while s >= lo + k && side.text(s - k) == side.text(e - k) {
        shifts.push(-(k as isize));
        k += 1;
    }
    let mut k = 1;
    while e + k <= hi && side.text(s + k - 1) == side.text(e + k - 1) {
        shifts.push(k as isize);
        k += 1;
    }
    let by = |v: usize, d: isize| (v as isize + d) as usize;
    let d = shifts
        .into_iter()
        // a block that opens on a blank line carries its own separator
        .min_by_key(|&d| (side.cuts((by(s, d), by(e, d))), !side.text(by(s, d)).trim().is_empty(), d.unsigned_abs(), d))
        .unwrap_or(0);
    Run { b: (by(r.b.0, d), by(r.b.1, d)), a: (by(r.a.0, d), by(r.a.1, d)) }
}

// a rewrite past this many lines is taken as it is rather than tried every way
const SETTLE_LINES: usize = 400;

// A run settled where it reads best: an add or take slid to definitions' edges, a lopsided rewrite split
// where fewer definitions are cut, so a call written into a function parts from a function added after it.
fn settle(r: Run, was: &Side, now: &Side, lo: (usize, usize), hi: (usize, usize)) -> Vec<Run> {
    let (bl, al) = (r.b.1 - r.b.0, r.a.1 - r.a.0);
    if bl == 0 || al == 0 {
        return vec![slide(r, was, now, lo, hi)];
    }
    let cost = |rs: &[Run]| -> usize { rs.iter().map(|x| now.cuts(x.a) + was.cuts(x.b)).sum() };
    let mut best = vec![r];
    let mut least = cost(&best);
    if least == 0 || bl == al || bl.max(al) > SETTLE_LINES {
        return best;
    }
    let (b0, b1, a0, a1) = (r.b.0, r.b.1, r.a.0, r.a.1);
    for k in 1..bl.max(al) {
        let options = if al > bl {
            // rewrite then add, or add then rewrite
            [
                (Run { b: (b0, b1), a: (a0, a0 + k) }, Run { b: (b1, b1), a: (a0 + k, a1) }),
                (Run { b: (b0, b0), a: (a0, a0 + k) }, Run { b: (b0, b1), a: (a0 + k, a1) }),
            ]
        } else {
            // rewrite then take, or take then rewrite
            [
                (Run { b: (b0, b0 + k), a: (a0, a1) }, Run { b: (b0 + k, b1), a: (a1, a1) }),
                (Run { b: (b0, b0 + k), a: (a0, a0) }, Run { b: (b0 + k, b1), a: (a0, a1) }),
            ]
        };
        for (head, tail) in options {
            let pure = |x: &Run| x.b.0 == x.b.1 || x.a.0 == x.a.1;
            let pair = if pure(&head) {
                [slide(head, was, now, lo, (tail.b.0, tail.a.0)), tail]
            } else {
                [head, slide(tail, was, now, (head.b.1, head.a.1), hi)]
            };
            let c = cost(&pair);
            if c < least {
                least = c;
                best = pair.to_vec();
            }
        }
    }
    best
}

// the before side with the runs switched on taken from the after side
fn build(was: &[&str], now: &[&str], runs: &[(Run, Label)], order: &[usize], on: &[bool]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for &i in order {
        let r = runs[i].0;
        let from = r.b.0.max(at);
        out.extend(was[at..from].iter().copied());
        let lines = if on[i] { &now[r.a.0..r.a.1] } else { &was[from..r.b.1.max(from)] };
        out.extend(lines.iter().copied());
        at = r.b.1.max(from);
    }
    out.extend(was[at..].iter().copied());
    out
}

// The texts a file passes through when changed a part at a time: each link's before, after and label.
// None when the change does not come apart cleanly.
#[allow(clippy::type_complexity)]
fn chain(lang: Language, before: Option<&str>, after: &str) -> Option<Vec<(Option<String>, String, Label)>> {
    let (was, now) = (Side::read(lang, before.unwrap_or_default()), Side::read(lang, after));
    let hunks = edit::hunks(before, Some(after));
    if hunks.is_empty() {
        return None;
    }
    let runs: Vec<Run> = hunks
        .iter()
        .map(|h| Run {
            b: (h.before.0 - 1, h.before.0 - 1 + h.before.1),
            a: (h.after.0 - 1, h.after.0 - 1 + h.after.1),
        })
        .collect();
    let mut settled: Vec<Run> = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        let lo = settled.last().map_or((0, 0), |p| (p.b.1, p.a.1));
        let hi = runs.get(i + 1).map_or((was.lines.len(), now.lines.len()), |n| (n.b.0, n.a.0));
        settled.extend(settle(*r, &was, &now, lo, hi));
    }

    let mut pieces: Vec<(Run, Label)> = Vec::new();
    for r in &settled {
        let (adds, takes) = (r.a.0 < r.a.1, r.b.0 < r.b.1);
        // a change inside one function is that function's
        let inside = adds.then(|| now.function_holding(r.a)).flatten().or_else(|| takes.then(|| was.function_holding(r.b)).flatten());
        if let Some(f) = inside {
            pieces.push((*r, Label::of(f, "modified")));
            continue;
        }
        match (adds, takes) {
            (true, false) => match now.pieces(r.a) {
                Some(cut) => pieces.extend(cut.into_iter().map(|a| (Run { b: r.b, a }, now.label(a, "added")))),
                None => pieces.push((*r, now.label(r.a, "added"))),
            },
            (false, true) => match was.pieces(r.b) {
                Some(cut) => pieces.extend(cut.into_iter().map(|b| (Run { b, a: r.a }, was.label(b, "removed")))),
                None => pieces.push((*r, was.label(r.b, "removed"))),
            },
            _ => {
                // a rewrite reads as the after side has it - changed, where the before side holds it too
                let mut l = now.label(r.a, "added");
                let held = was.defs.iter().any(|d| d.kind == l.kind && l.name.as_ref() == Some(&d.name) && d.owner == l.owner);
                if held || matches!(l.kind, "imports" | "code") {
                    l.change = "modified";
                }
                pieces.push((*r, l));
            }
        }
    }

    // a part per definition, each sitting where it first appears
    let mut groups: Vec<(Label, usize, Vec<usize>)> = Vec::new();
    for (i, (r, l)) in pieces.iter().enumerate() {
        let at = if l.change == "removed" { r.b.0 } else { r.a.0 };
        match groups.iter_mut().find(|g| g.0.joins(l)) {
            Some(g) => {
                if g.0.change != l.change {
                    g.0.change = "modified";
                }
                g.1 = g.1.min(at);
                g.2.push(i);
            }
            None => groups.push((l.clone(), at, vec![i])),
        }
    }
    groups.sort_by_key(|g| (g.0.rank(), g.1));

    // runs in the order they sit, so any set of them applies cleanly
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by_key(|&i| (pieces[i].0.b.0, pieces[i].0.a.0));
    // every part together must come to the after side, or the parts are not to be trusted
    if build(&was.lines, &now.lines, &pieces, &order, &vec![true; pieces.len()]) != after {
        return None;
    }
    let mut on = vec![false; pieces.len()];
    let mut prev = before.map(str::to_string);
    let mut links = Vec::new();
    for (n, (label, _, members)) in groups.iter().enumerate() {
        for &i in members {
            on[i] = true;
        }
        let text = if n + 1 == groups.len() { after.to_string() } else { build(&was.lines, &now.lines, &pieces, &order, &on) };
        links.push((prev.replace(text.clone()), text, label.clone()));
    }
    Some(links)
}
