use super::{Graph, MAX_LINTS};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

struct Lint {
    rule: &'static str,
    severity: &'static str,
    file: String,
    line: usize,
    function: String,
    language: &'static str,
    message: String,
    hint: String,
}

impl Lint {
    fn json(&self) -> Value {
        json!({
            "rule": self.rule,
            "severity": self.severity,
            "file": self.file,
            "line": self.line,
            "function": self.function,
            "language": self.language,
            "message": self.message,
            "hint": self.hint,
        })
    }
}

// Rule catalogue, published with the payload so the UI can explain what was
// looked for - including in languages where a rule cannot fire.
pub fn rule_catalogue() -> Value {
    json!([
        {"rule": "inline-candidate", "severity": "info",
         "what": "Small, branch-free function called from several places.",
         "evidence": "body line count, branch count, and caller count from the call graph.",
         "limits": "Cannot see whether the compiler already inlines it."},
        {"rule": "unroll-candidate", "severity": "info",
         "what": "Loop whose trip count is an integer literal small enough to unroll.",
         "evidence": "loop header parsed to a constant bound.",
         "limits": "Only literal bounds; a const-valued bound reads as unknown. Most compilers already unroll these."},
        {"rule": "deep-loop-nest", "severity": "warn",
         "what": "Three or more nested loops in one function.",
         "evidence": "loop nesting depth from the syntax tree.",
         "limits": "Nesting depth is not asymptotic complexity - the bounds may be tiny."},
        {"rule": "leak-risk", "severity": "warn",
         "what": "Resource acquired without a matching release in the same function.",
         "evidence": "acquire/release call-name pairs for the language, balanced per release name so one `Close` discharges an `Open`, an `OpenFile` or a `Dial` alike; `with`/`defer` count as released.",
         "limits": "Name-matched and function-local, with no data flow: the release only has to be called somewhere in the same body, so it is not checked to act on the handle that was acquired, and a release reached through a differently named wrapper (`defer closeIt(f)`), a caller, or a destructor reads as missing."},
        {"rule": "high-complexity", "severity": "warn",
         "what": "Many decision points in one function.",
         "evidence": "1 + branches + loops (cyclomatic-style) from the syntax tree.",
         "limits": "Counts syntax, not paths actually reachable."},
        {"rule": "long-function", "severity": "info",
         "what": "Function definition spanning many lines.",
         "evidence": "definition span.",
         "limits": "Includes comments and nested closures."},
        {"rule": "many-params", "severity": "info",
         "what": "Long parameter list - often past the register-argument budget.",
         "evidence": "parameter-list node count.",
         "limits": "Does not know parameter sizes or the target ABI."},
        {"rule": "no-callers", "severity": "info",
         "what": "Function that nothing in the map calls.",
         "evidence": "in-degree zero in the call graph, and the name appears at no call site.",
         "limits": "Cannot see a function used as a value (`.map(f)`), an entry point, an exported API, a trait/interface impl, or dynamic dispatch - all look uncalled."},
    ])
}

pub(super) fn lints(g: &Graph) -> (Vec<Value>, bool) {
    let mut out: Vec<Lint> = Vec::new();
    // every call name that appears anywhere, for the `no-callers` rule
    let mut called_names: BTreeSet<&str> = BTreeSet::new();
    for c in g.caches {
        for call in &c.calls {
            called_names.insert(call.name.as_str());
        }
    }

    for i in 0..g.nodes.len() {
        // module scope has no body of its own to measure, and "nobody calls
        // this file's top level" is not a finding
        if g.is_test(i) || g.is_module(i) {
            continue;
        }
        let f = g.func(i);
        let m = &f.metrics;
        let lang = g.lang(i);
        let (file, name) = (g.file(i), f.name.clone());
        let callers = g.into[i].len();
        let mut push = |rule, severity, line, message, hint: String| {
            out.push(Lint {
                rule,
                severity,
                file: file.clone(),
                line,
                function: name.clone(),
                language: lang.as_str(),
                message,
                hint,
            })
        };

        if m.body_lines <= 5 && m.loops.is_empty() && m.branches <= 1 && !m.recursive && callers >= 3
        {
            push(
                "inline-candidate",
                "info",
                f.line,
                format!(
                    "{} lines, {} branch(es), called from {callers} places",
                    m.body_lines, m.branches
                ),
                format!("{}: {}", lang.as_str(), lang.inline_hint()),
            );
        }
        for l in &m.loops {
            // an inner loop is the classic unroll target, so depth is reported
            // rather than filtered on
            if let Some(trip) = l.trip {
                if trip > 0 && trip <= 8 {
                    let nest = if l.depth > 1 {
                        format!(", innermost at nesting depth {}", l.depth)
                    } else {
                        String::new()
                    };
                    push(
                        "unroll-candidate",
                        "info",
                        l.line,
                        format!("{} loop with a constant trip count of {trip}{nest}", l.kind),
                        "small fixed bound; check whether the compiler already unrolls it before hand-unrolling".into(),
                    );
                }
            }
        }
        if m.max_loop_depth() >= 3 {
            let line = m.loops.iter().find(|l| l.depth >= 3).map(|l| l.line).unwrap_or(f.line);
            push(
                "deep-loop-nest",
                "warn",
                line,
                format!("{} nested loop levels", m.max_loop_depth()),
                "hoist the inner loop into its own function, or flatten the iteration".into(),
            );
        }
        // Acquires without a matching release in the same body
        let release_for = |acq: &str| {
            lang.resource_pairs()
                .iter()
                .find(|(a, _)| *a == acq)
                .map(|(_, r)| *r)
        };
        let mut balance: BTreeMap<&str, (usize, usize, usize, BTreeSet<&str>)> = BTreeMap::new();
        for r in &m.resources {
            // a release is keyed by the name actually called; an acquire by the
            // release its pair calls for
            let key = if r.acquire {
                match release_for(r.pair) {
                    Some(k) => k,
                    None => continue,
                }
            } else {
                r.name.as_str()
            };
            let e = balance.entry(key).or_default();
            match (r.acquire, r.guarded) {
                (true, false) => {
                    e.0 += 1;
                    e.3.insert(r.pair);
                }
                (true, true) => e.2 += 1,
                (false, _) => e.1 += 1,
            }
        }
        for (release, (acquires, releases, guarded, acquired_by)) in balance {
            if acquires > releases {
                let line = m
                    .resources
                    .iter()
                    .find(|r| r.acquire && !r.guarded && release_for(r.pair) == Some(release))
                    .map(|r| r.line)
                    .unwrap_or(f.line);
                // which acquires are unmatched cannot be told apart, so name
                // every one that needs this release
                let names = acquired_by.iter().copied().collect::<Vec<_>>().join("/");
                push(
                    "leak-risk",
                    "warn",
                    line,
                    format!(
                        "{} unreleased `{names}` ({releases} matching `{release}`, {guarded} auto-released)",
                        acquires - releases
                    ),
                    format!("pair it with `{release}`, or hand ownership to a caller that does"),
                );
            }
        }
        if m.complexity() >= 15 {
            push(
                "high-complexity",
                "warn",
                f.line,
                format!(
                    "complexity {} ({} branches, {} loops)",
                    m.complexity(),
                    m.branches,
                    m.loops.len()
                ),
                "split the decision points into named helpers".into(),
            );
        }
        if m.body_lines >= 120 {
            push(
                "long-function",
                "info",
                f.line,
                format!("{} lines", m.body_lines),
                "long bodies hide their own structure".into(),
            );
        }
        if m.params >= 6 {
            push(
                "many-params",
                "info",
                f.line,
                format!("{} parameters", m.params),
                "group related parameters into a struct".into(),
            );
        }
        if callers == 0 && !called_names.contains(f.name.as_str()) && f.name != "main" {
            push(
                "no-callers",
                "info",
                f.line,
                "no call site anywhere in the map".into(),
                "dead code - or passed as a function reference, exported, or dispatched dynamically, none of which the call map sees"
                    .into(),
            );
        }
    }

    // worst first, then stable by location
    let rank = |s: &str| if s == "warn" { 0 } else { 1 };
    out.sort_by(|a, b| {
        (rank(a.severity), a.rule, &a.file, a.line).cmp(&(rank(b.severity), b.rule, &b.file, b.line))
    });
    let truncated = out.len() > MAX_LINTS;
    out.truncate(MAX_LINTS);
    (out.iter().map(Lint::json).collect(), truncated)
}
