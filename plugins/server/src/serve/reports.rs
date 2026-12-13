use super::*;

// resolved dependency set plus whatever the advisory database had to say about it
pub(super) fn md_security(r: &sast::SastReport, floor: sast::Severity, rule: Option<&str>) -> String {
    use std::fmt::Write;
    let shown: Vec<&sast::Finding> = r
        .findings
        .iter()
        .filter(|f| f.severity <= floor)
        .filter(|f| rule.is_none_or(|want| f.rule == want))
        .collect();

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# security - {} finding(s) across {} file(s)",
        shown.len(),
        r.files_scanned
    );
    let _ = writeln!(
        out,
        "high {}, medium {}, low {} (test scopes excluded unless include_tests)",
        r.by_severity(sast::Severity::High),
        r.by_severity(sast::Severity::Medium),
        r.by_severity(sast::Severity::Low)
    );

    if shown.is_empty() {
        out.push_str(
            "\nnothing matched. These are syntax-level rules with no data flow behind them, \
             so this is not a proof of safety.\n",
        );
    }

    for f in &shown {
        let _ = write!(
            out,
            "\n[{}] {} - {}:{} in {}\n    {}\n    evidence: {}\n    {} - {}\n",
            f.severity.as_str(),
            f.rule,
            f.file,
            f.line,
            f.function,
            f.message,
            f.evidence,
            f.cwe,
            f.hint,
        );
    }

    out.push_str("\n## rules\n");
    for (name, cwe, what) in sast::rule_catalogue() {
        let n = r.findings.iter().filter(|f| f.rule == name).count();
        let _ = writeln!(out, "- {name} ({cwe}) - {what}: {n} finding(s)");
    }
    out.push_str(
        "\nEvery finding is a syntax match with no type or data-flow information behind it - \
         read the evidence and confirm in the source before acting on one.\n",
    );
    out
}

pub(super) fn md_vulnerabilities(r: &audit::AuditReport, offline: bool, with_dev: bool) -> String {
    use std::fmt::Write;
    let shown: Vec<&audit::Finding> = if with_dev {
        r.findings.iter().collect()
    } else {
        r.runtime_findings()
    };
    let mut out = String::new();

    if r.packages.is_empty() {
        return "# vulnerabilities\n\nno lockfile found under this root, so no version could be \
                resolved. A manifest range like `1` or `^2.0` names nothing an advisory can be \
                matched against - run the package manager to produce a lockfile."
            .to_string();
    }

    let _ = writeln!(
        out,
        "# vulnerabilities - {} finding(s) across {} package(s)",
        shown.len(),
        r.packages.len()
    );
    let _ = writeln!(
        out,
        "{} resolved from {} lockfile(s), {} direct and {} transitive",
        r.packages.len(),
        r.lockfiles.len(),
        r.direct_count(),
        r.packages.len() - r.direct_count()
    );
    out.push('\n');
    for lock in &r.lockfiles {
        let n = r.packages.iter().filter(|p| &p.lockfile == lock).count();
        let _ = writeln!(out, "- {lock} - {n} package(s)");
    }

    if !r.unresolved.is_empty() {
        // a coverage gap is not a clean result, so it is never left implicit
        let _ = write!(out, "\n## not resolved ({})\n", r.unresolved.len());
        for u in &r.unresolved {
            let _ = writeln!(out, "- {} - {}", u.manifest, u.reason);
        }
    }
    if offline {
        out.push_str("\nthe advisory database was not consulted (offline)\n");
        return out;
    }
    if let Some(err) = &r.error {
        // the resolution above still stands, only the assessment is missing
        let _ = write!(out, "\nnot assessed - {err}\n");
        return out;
    }
    if shown.is_empty() {
        let scope = if with_dev { "" } else { " that reach production" };
        let _ = write!(out, "\nno known advisories against these packages{scope}\n");
        return out;
    }

    let runtime = shown.iter().filter(|f| !f.package.dev).count();
    let _ = write!(
        out,
        "\n## findings ({runtime} runtime, {} dev-only)\n",
        shown.len() - runtime
    );
    for f in shown {
        let p = &f.package;
        let _ = write!(
            out,
            "\n[{}] {} {} - {}, {}, {}\n    {}\n    {}\n    {} {}\n",
            f.advisory.severity,
            p.name,
            p.version,
            p.ecosystem.label(),
            if p.direct { "direct" } else { "transitive" },
            if p.dev { "dev-only" } else { "runtime" },
            f.advisory.summary,
            match &f.advisory.fixed {
                Some(v) => format!("fixed in {v}"),
                None => "no fixed version published".to_string(),
            },
            f.advisory.id,
            f.advisory.url,
        );
    }
    out
}

// `file:line`, the form every other tool here emits
fn at(v: &Value) -> String {
    format!("{}:{}", jstr(v, "file"), jnum(v, "line"))
}

// With no `.ccc/map.json`, `changes` names the implicit whole-root service
// `.`, which on its own tells a reader nothing.
fn svc(name: &str) -> &str {
    if name == "." {
        "whole project"
    } else {
        name
    }
}

fn svc_names(v: &Value, k: &str) -> String {
    jarr(v, k)
        .iter()
        .filter_map(|x| x.as_str())
        .map(svc)
        .collect::<Vec<_>>()
        .join(", ")
}

// Evidence, not an index: a helper named by forty tests would otherwise fill
// the result with names that add nothing after the first few.
fn jnames_capped(v: &Value, k: &str, cap: usize) -> String {
    let all = jarr(v, k);
    let shown: Vec<&str> = all.iter().filter_map(|x| x.as_str()).take(cap).collect();
    let mut s = shown.join(", ");
    if all.len() > cap {
        s.push_str(&format!(" (+{} more)", all.len() - cap));
    }
    s
}

// The change set is unavailable outside a git repo, on a shallow clone, or with no base ref.
// Say which, rather than render an empty list that reads as "nothing changed".
fn md_unavailable(what: &str, v: &Value) -> Option<String> {
    if jbool(v, "available") || v.get("available").is_none() {
        return None;
    }
    Some(format!(
        "# {what}\nunavailable: {}\n\n{}\n",
        jstr(v, "reason"),
        jstr(v, "hint")
    ))
}

// a `PromptsReport` reshaped to what `md_prompts` and the `/prompts` route
// already expect from `changes`'s cached
fn prompts_value(report: &crate::prompts::PromptsReport) -> Value {
    let changed_files: Vec<Value> = report
        .attributed
        .iter()
        .map(|(path, refs)| json!({"path": path, "prompted_by": refs}))
        .collect();
    json!({
        "base": report.base,
        "turns": report.turns,
        "changed_files": changed_files,
        "unattributed": report.unattributed,
    })
}

// `session` / `agent` / `model` narrow the attribution to one caller's own
// conversation
pub(super) fn prompts_filtered(
    root: &Path,
    root_label: &str,
    base: Option<&str>,
    session: Option<&str>,
    agent: Option<&str>,
    model: Option<&str>,
) -> Value {
    let opts = crate::prompts::PromptsOptions {
        base: base.map(str::to_string),
        agent: agent.map(str::to_string),
        session: session.map(str::to_string),
        model: model.map(str::to_string),
        ..Default::default()
    };
    match crate::prompts::prompts(root, root_label, &opts) {
        Ok(report) => prompts_value(&report),
        Err(e) => json!({
            "available": false,
            "reason": e.to_string(),
            "hint": "The change set diffs the branch against its base. In CI, fetch history \
                     (actions/checkout with fetch-depth: 0); locally, make sure the branch \
                     has an upstream such as origin/main.",
        }),
    }
}

pub(super) fn md_prompts(v: &Value, page: Page) -> String {
    if let Some(why) = md_unavailable("prompts", v) {
        return why;
    }
    let turns = jarr(v, "turns");
    let files = jarr(v, "changed_files");
    let attributed: Vec<&Value> = files
        .iter()
        .filter(|f| !jarr(f, "prompted_by").is_empty())
        .collect();
    let unattributed = jarr(v, "unattributed");

    let mut out = format!(
        "# prompts\n{} request(s) against this branch, {} changed file(s) explained, {} not\n",
        turns.len(),
        attributed.len(),
        unattributed.len(),
    );
    if turns.is_empty() {
        out.push_str(
            "no local claude or copilot records name this project. \
             The agent may not have run here, or its history has rotated.\n",
        );
        return out;
    }

    // requests once, numbered, so the rows below cite rather than repeat them
    let slot: BTreeMap<String, usize> = turns
        .iter()
        .enumerate()
        .map(|(i, t)| (jstr(t, "id"), i + 1))
        .collect();
    let body: String = turns
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let n = jarr(t, "edits").len();
            format!(
                "#{} {} {} ({} edit(s)) {}\n",
                i + 1,
                jstr(t, "agent"),
                jstr(t, "ts"),
                n,
                jstr(t, "prompt"),
            )
        })
        .collect();
    md_section(&mut out, "requests", &body);

    let (window, note) = page.window(&attributed);
    let rows: String = window
        .iter()
        .map(|f| {
            let cited: Vec<String> = jarr(f, "prompted_by")
                .iter()
                .map(|p| {
                    let span = match &jarr(p, "lines")[..] {
                        [a, b] => format!("L{a}-{b} "),
                        _ => String::new(),
                    };
                    let n = slot.get(&jstr(p, "turn")).copied().unwrap_or(0);
                    format!("{span}[{}] #{n}", jstr(p, "evidence"))
                })
                .collect();
            format!("{}: {}\n", jstr(f, "path"), cited.join(", "))
        })
        .collect();
    md_section(&mut out, &format!("attributed changes {note}"), &rows);

    if !unattributed.is_empty() {
        let body: String = unattributed
            .iter()
            .map(|p| format!("{}\n", p.as_str().unwrap_or_default()))
            .collect();
        md_section(&mut out, "no request explains", &body);
    }
    out
}

use crate::prompts::md_secrets;

pub(super) fn md_changes(v: &Value, page: Page) -> String {
    if let Some(why) = md_unavailable("changes", v) {
        return why;
    }
    let c = v.get("counts").cloned().unwrap_or(json!({}));
    let short = |k: &str| jstr(v, k).chars().take(9).collect::<String>();
    let mut out = format!(
        "# changes\nbase {} ({}..{}) - {} service(s)\n{} file(s), {} function(s) changed: {} untested, {} unattributed, {} uncertain\nservices to test: {}\n",
        jstr(v, "base"),
        short("base_sha"),
        short("head_sha"),
        jarr(v, "services").len(),
        jnum(&c, "changed_files"),
        jnum(&c, "changed_functions"),
        jarr(v, "untested").len(),
        jnum(&c, "unattributed"),
        jnum(&c, "uncertain"),
        {
            let s = svc_names(v, "services_to_test");
            if s.is_empty() { "(none)".into() } else { s }
        },
    );
    let unresolved_calls = jnum(&c, "unresolved_test_calls");
    if unresolved_calls > 0 {
        out.push_str(&format!(
            "{unresolved_calls} test call(s) name nothing the map holds with evidence - tests may reach more than this says\n"
        ));
    }
    out.push_str(&md_secrets(&jarr(&v["secrets"], "findings")));

    // the quickest tests that run every change a test reaches - each one in `test_triggers`' list as well
    let minimal = &v["minimal_tests"];
    let picked = jarr(minimal, "tests");
    if !picked.is_empty() {
        let mut body = format!(
            "{} of {} test(s) tied to the change run {} of {} changed function(s), every one a test reaches - unit tests counted the quickest{}\n",
            picked.len(),
            jnum(minimal, "candidates"),
            jnum(minimal, "functions"),
            jnum(minimal, "changed"),
            if jbool(minimal, "exact") { "" } else { " - found greedily, so not proven the quickest" }
        );
        for t in &picked {
            let owner = jstr(t, "owner");
            let name = if owner.is_empty() { jstr(t, "test") } else { format!("{owner}.{}", jstr(t, "test")) };
            let took = t.get("duration_ms").and_then(|x| x.as_u64()).map(|ms| format!(", took {ms}ms")).unwrap_or_default();
            body.push_str(&format!("{name} ({}{took}) at {} - runs {}\n", jstr(t, "kind"), at(t), jarr(t, "runs").len()));
        }
        for c in jarr(minimal, "commands") {
            match c.get("command").and_then(|x| x.as_str()) {
                Some(command) => body.push_str(&format!("run: `{command}`\n")),
                None => body.push_str(&format!("no command for {} test(s): {}\n", jnum(&c, "selects"), jstr(&c, "reason"))),
            }
        }
        md_section(&mut out, "minimal tests", &body);
    }

    let funcs = jarr(v, "changed_functions");
    let (window, note) = page.apply(&funcs);
    let body: String = window
        .iter()
        .map(|f| {
            let lines = jarr(f, "lines");
            let span = match &lines[..] {
                [a, b] => format!("{a}-{b}"),
                _ => jnum(f, "line").to_string(),
            };
            format!(
                "{}:{} {} [{}] {}\n",
                jstr(f, "file"),
                span,
                jstr(f, "function"),
                svc_names(f, "services"),
                coverage_label(f),
            )
        })
        .collect();
    md_section(&mut out, &format!("changed functions {note}"), &body);

    let edges: String = jarr(v, "edges")
        .iter()
        .map(|e| {
            let mut tags = Vec::new();
            if jbool(e, "declared") {
                tags.push("declared");
            }
            if jbool(e, "detected") {
                tags.push("detected");
            }
            format!(
                "{} -> {} [{}] {}\n",
                svc(&jstr(e, "from")),
                svc(&jstr(e, "to")),
                tags.join("+"),
                jarr(e, "symbols")
                    .iter()
                    .filter_map(|s| s.get("symbol").and_then(|x| x.as_str()))
                    .take(8)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .collect();
    md_section(&mut out, "service edges", &edges);

    // calls the resolver refused to attribute: the honest counterpart to the
    // edges above, and the first place to look when an edge is missing
    let unresolved: String = jarr(v, "unresolved_calls")
        .iter()
        .take(40)
        .map(|u| {
            format!(
                "{} {} at {} - candidates: {}\n",
                svc(&jstr(u, "from")),
                jstr(u, "symbol"),
                at(u),
                {
                    let c = svc_names(u, "candidates");
                    if c.is_empty() { "none".into() } else { c }
                }
            )
        })
        .collect();
    md_section(&mut out, "unresolved calls", &unresolved);

    // What the branch did to the metric names
    let telemetry = v.get("telemetry").cloned().unwrap_or(json!({}));
    let metrics: String = jarr(&telemetry, "changes")
        .iter()
        .map(|m| {
            let was = jstr(m, "was");
            let mut line = format!("{} {}", jstr(m, "kind"), jstr(m, "name"));
            if !was.is_empty() {
                line.push_str(&format!(" (was {was})"));
            }
            if jbool(m, "breaking") {
                line.push_str(" BREAKING");
            }
            let detail: Vec<String> = jarr(m, "detail")
                .into_iter()
                .filter_map(|d| d.as_str().map(str::to_string))
                .collect();
            if !detail.is_empty() {
                line.push_str(&format!(" - {}", detail.join(", ")));
            }
            line.push('\n');
            line
        })
        .collect();
    md_section(&mut out, "telemetry", &metrics);
    out
}

// How a changed function is covered, as its `coverage` label says - never read off an empty `tested_by`,
// which a function reached through its callers, or one only test code naming no test reaches, also has
fn coverage_label(f: &Value) -> String {
    let tests = |k: &str| {
        let names: Vec<String> = jarr(f, k).iter().take(5).map(|s| jstr(s, "test")).collect();
        names.join(", ")
    };
    match jstr(f, "coverage").as_str() {
        "direct" => format!("tested_by: {}", jnames_capped(f, "tested_by", 5)),
        "reachable" => format!(
            "reachable: {} call(s) below {} - by {}",
            jnum(f, "distance"),
            jnames_capped(f, "reached_via", 3),
            tests("reached_by")
        ),
        "unattributed" => {
            let places: Vec<String> = jarr(f, "unattributed")
                .iter()
                .take(3)
                .map(|u| match u.get("helper").and_then(Value::as_str) {
                    Some(h) => format!("{h} at {}:{}", jstr(u, "file"), jnum(u, "line")),
                    None => format!("top level of {}:{}", jstr(u, "file"), jnum(u, "line")),
                })
                .collect();
            format!("UNATTRIBUTED: test code naming no test reaches it - {}", places.join(", "))
        }
        "uncertain" => format!("UNCERTAIN: a call that may reach another definition, from {}", tests("maybe_tested_by")),
        "test" => "test".to_string(),
        _ => "UNTESTED".to_string(),
    }
}

// A name filter selecting 80 tests runs to kilobytes; past the budget a command is described, with where
// /insights.json serves it whole. Never truncated: a half-copied one silently selects the wrong tests.
fn md_commands(cmds: &[Value], whole_at: &str) -> String {
    const MAX_COMMAND: usize = 1200;
    cmds.iter()
        .map(|x| {
            // no runner selects these by name: the reason, never a guessed command
            if x["command"].is_null() {
                return format!("(no command for {} {} test(s): {})\n", jstr(x, "language"), jnum(x, "selects"), jstr(x, "reason"));
            }
            let cmd = jstr(x, "command");
            if cmd.len() > MAX_COMMAND {
                format!(
                    "({}: a filter naming {} tests, {} chars - omitted)\n  \
                     Run the whole suite instead; the exact command is in /insights.json \
                     under {whole_at}.\n",
                    jstr(x, "language"),
                    jnum(x, "selects"),
                    cmd.len(),
                )
            } else {
                format!(
                    "$ {cmd}\n  ({}, selects {}) {}\n",
                    jstr(x, "language"),
                    jnum(x, "selects"),
                    jstr(x, "caveat")
                )
            }
        })
        .collect()
}

// what a recorded run saw execute the change, in the selection asked for - safe unless `minimal`
fn md_observed(v: &Value, select: Option<&str>) -> Option<(String, String)> {
    let o = v.get("observed")?;
    let mode = if select == Some("minimal") { "minimal" } else { "safe" };
    let sel = &o[mode];
    let fixtures = jarr(sel, "fixtures");
    let mut body = format!(
        "{} fixture(s), cost {} - a recorded run saw {} of {} changed function(s) execute, from {} record(s) in {} source(s){}\n",
        fixtures.len(),
        jnum(sel, "cost"),
        jnum(o, "observed_functions"),
        jnum(&v["counts"], "changed_functions"),
        jnum(o, "records"),
        jarr(o, "sources").len(),
        if mode == "minimal" && !jbool(sel, "exact") { " - found greedily, so not proven the cheapest" } else { "" },
    );
    body.push_str(&md_commands(&jarr(sel, "commands"), &format!("test_triggers.observed.{mode}.commands")));
    for f in &fixtures {
        // each changed function it ran - with how many times, when its probe counted
        let ran: Vec<String> = jarr(f, "ran")
            .iter()
            .map(|r| match r["calls"].as_u64() {
                Some(n) => format!("{} ×{n}", jstr(r, "function")),
                None => jstr(r, "function").to_string(),
            })
            .collect();
        let place = if jstr(f, "file").is_empty() { "(outside this repo)".to_string() } else { at(f) };
        body.push_str(&format!(
            "[{}] {} {} - ran {}{}\n",
            jstr(f, "kind"),
            place,
            jstr(f, "fixture"),
            if ran.is_empty() { "nothing that changed".to_string() } else { ran.join(", ") },
            if jbool(f, "changed") { " - and changed itself" } else { "" },
        ));
    }
    let unobserved = jarr(o, "unobserved").len();
    if unobserved > 0 {
        body.push_str(&format!("{unobserved} changed function(s) no recorded fixture ran - the run list above is all there is for them\n"));
    }
    for e in jarr(o, "errors") {
        body.push_str(&format!("! {}\n", e.as_str().unwrap_or_default()));
    }
    Some((format!("observed - {mode}"), body))
}

pub(super) fn md_triggers(v: &Value, targets: &Value, select: Option<&str>, page: Page) -> String {
    if let Some(why) = md_unavailable("test triggers", v) {
        return why;
    }
    let c = v.get("counts").cloned().unwrap_or(json!({}));
    let mut out = format!(
        "# test triggers\nbase {} - {} of {} test(s) trigger, {} directly, {} gap(s)\n{} function(s) changed in {} file(s); {} uncommitted\n",
        jstr(v, "base"),
        jnum(&c, "tests_to_run"),
        jnum(v, "total_tests"),
        jnum(&c, "direct"),
        jnum(&c, "gaps"),
        jnum(&c, "changed_functions"),
        jnum(&c, "changed_files"),
        jnum(&c, "uncommitted_files"),
    );
    if jbool(v, "full_suite_advised") {
        out.push_str(
            "the trigger set covers most of the suite - run everything, a long name filter is slower and more fragile\n",
        );
    }
    if v.get("complete") == Some(&Value::Bool(false)) {
        out.push_str(&format!(
            "INCOMPLETE: the run list may miss tests - {} change(s) nothing traces, {} test(s) that may reach the change, \
             {} place(s) of test code naming no test. Only the full suite is sure to cover it.\n",
            jnum(&c, "unmapped"),
            jnum(&c, "uncertain"),
            jnum(&c, "unattributed"),
        ));
    }

    md_section(&mut out, "commands", &md_commands(&jarr(v, "commands"), "test_triggers.commands"));

    let run = jarr(v, "run");
    let (window, note) = page.apply(&run);
    let body: String = window
        .iter()
        .map(|r| {
            let d = jnum(r, "distance");
            format!(
                "{:<7} {} {} - {}\n",
                if d == 0 {
                    "direct".to_string()
                } else {
                    format!("{d} hop{}", if d > 1 { "s" } else { "" })
                },
                at(r),
                owned_test(r),
                jstr(r, "reason")
            )
        })
        .collect();
    md_section(&mut out, &format!("run {note}"), &body);
    if let Some((title, body)) = md_observed(v, select) {
        md_section(&mut out, &title, &body);
    }

    // what is said rather than run: tests that only may reach the change, test code naming no test, and the
    // changes nothing traces - each capped to the same window as the run list
    let maybe = jarr(v, "uncertain");
    let (window, note) = page.apply(&maybe);
    let body: String = window
        .iter()
        .map(|m| format!("{} {} - {}\n", at(m), owned_test(m), jstr(m, "reason")))
        .collect();
    md_section(&mut out, &format!("uncertain {note}"), &body);
    let places = jarr(v, "unattributed");
    let (window, note) = page.apply(&places);
    let body: String = window
        .iter()
        .map(|u| {
            let what = match u.get("helper").and_then(Value::as_str) {
                Some(h) => format!("helper {h}, which no test is seen calling,"),
                None => "the file's top level".to_string(),
            };
            format!("{} {what} reaches {}\n", at(u), jnames_capped(u, "covers", 3))
        })
        .collect();
    md_section(&mut out, &format!("unattributed {note}"), &body);
    let unmapped = jarr(v, "unmapped");
    let (window, note) = page.apply(&unmapped);
    let body: String = window
        .iter()
        .map(|u| {
            let lines = jarr(u, "lines");
            let span = match &lines[..] {
                [a, b] if a == b => format!(":{a}"),
                [a, b] => format!(":{a}-{b}"),
                _ => String::new(),
            };
            let what = match jstr(u, "kind").as_str() {
                "definition" => format!("{} {}", jstr(u, "definition"), jstr(u, "name")),
                "deleted_function" => format!("deleted function {}", jstr(u, "name")),
                "module_code" if jbool(u, "removed") => "code outside any function, removed".to_string(),
                "module_code" => "code outside any function or test".to_string(),
                _ => format!("{} file the map does not read", jstr(u, "status")),
            };
            format!("{}{span} {what}\n", jstr(u, "file"))
        })
        .collect();
    md_section(&mut out, &format!("unmapped {note}"), &body);

    // Each gap is a `target` id into `test_targets`; the recommendation lives
    // there and is looked up rather than restated.
    let rows = jarr(targets, "targets");
    let by_id: BTreeMap<String, &Value> = rows.iter().map(|t| (jstr(t, "id"), t)).collect();
    let all_gaps = jarr(v, "add");
    // gaps get the same window as the run list - on a large branch there are
    // more of them than tests, and an unpaged list would dwarf everything above
    let (gap_window, gap_note) = page.apply(&all_gaps);
    let gaps: String = gap_window
        .iter()
        .map(|a| {
            let id = jstr(a, "target");
            match by_id.get(&id) {
                Some(t) => format!(
                    "[{}] {} {} - {}\n",
                    jstr(t, "kind"),
                    at(t),
                    jstr(t, "function"),
                    jstr(t, "suggest")
                ),
                None => format!("{id} - nothing covers it\n"),
            }
        })
        .collect();
    md_section(&mut out, &format!("missing coverage {gap_note}"), &gaps);
    out.push_str(&format!("\n{}\n", jstr(v, "note")));
    out
}

// a test as its runner names it: `Class.test` for a method, the bare name otherwise
fn owned_test(r: &Value) -> String {
    match r.get("owner").and_then(Value::as_str) {
        Some(owner) => format!("{owner}.{}", jstr(r, "test")),
        None => jstr(r, "test"),
    }
}

pub(super) fn md_targets(v: &Value, kind: Option<&str>, page: Page) -> String {
    let s = v.get("summary").cloned().unwrap_or(json!({}));
    let by_kind = s
        .get("by_kind")
        .and_then(|b| b.as_object())
        .map(|b| {
            b.iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let mut out = format!(
        "# test targets\n{} function(s) ranked, {} with no test naming them\nby kind: {by_kind}\n",
        jnum(&s, "functions"),
        jnum(&s, "untested"),
    );

    let all = jarr(v, "targets");
    let rows: Vec<Value> = match kind {
        Some(k) => all
            .iter()
            .filter(|t| jstr(t, "kind") == k || jarr(t, "also").iter().any(|a| a == k))
            .cloned()
            .collect(),
        None => all,
    };
    let (window, note) = page.apply(&rows);
    let body: String = window
        .iter()
        .map(|t| {
            let why = jarr(t, "why")
                .iter()
                .map(|w| jstr(w, "detail"))
                .collect::<Vec<_>>()
                .join("; ");
            let mut l = format!(
                "[{}] {} {} ({}) priority {}{}\n  {}\n",
                jstr(t, "kind"),
                at(t),
                jstr(t, "function"),
                svc(&jstr(t, "service")),
                jnum(t, "priority"),
                if jbool(t, "covered") { "" } else { " UNTESTED" },
                jstr(t, "suggest"),
            );
            if !why.is_empty() {
                l.push_str(&format!("  because: {why}\n"));
            }
            for sem in jarr(t, "semantics").iter().filter_map(|x| x.as_str()) {
                l.push_str(&format!("  - {sem}\n"));
            }
            l
        })
        .collect();
    md_section(&mut out, &format!("targets {note}"), &body);

    // the rubric is what makes a `kind` actionable rather than a label
    let rubric: String = jarr(v, "rubric")
        .iter()
        .map(|r| {
            format!(
                "{} - {} (chosen when {})\n",
                jstr(r, "kind"),
                jstr(r, "for"),
                jstr(r, "chosen_when")
            )
        })
        .collect();
    md_section(&mut out, "kinds", &rubric);
    out.push_str(&format!("\n{}\n", jstr(v, "note")));
    out
}

pub(super) fn md_lints(v: &Value, rule: Option<&str>, page: Page) -> Result<String, String> {
    let catalogue = jarr(v, "rules");
    // A misspelled rule that quietly returns nothing reads as "clean". Refuse
    // it and name the rules that exist.
    if let Some(r) = rule {
        if !catalogue.iter().any(|c| jstr(c, "rule") == r) {
            return Err(format!(
                "unknown rule '{r}'; expected one of {}",
                catalogue
                    .iter()
                    .map(|c| jstr(c, "rule"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let all = jarr(v, "findings");
    let rows: Vec<Value> = match rule {
        Some(r) => all.iter().filter(|f| jstr(f, "rule") == r).cloned().collect(),
        None => all,
    };
    let mut out = format!("# lints\n{} finding(s)\n", rows.len());
    if jbool(v, "truncated") {
        out.push_str("the finding list hit its cap - narrow it with `rule`\n");
    }
    let (window, note) = page.apply(&rows);
    let body: String = window
        .iter()
        .map(|f| {
            format!(
                "[{}] {} {} in `{}` - {}\n  {}\n",
                jstr(f, "severity"),
                jstr(f, "rule"),
                at(f),
                jstr(f, "function"),
                jstr(f, "message"),
                jstr(f, "hint"),
            )
        })
        .collect();
    md_section(&mut out, &format!("findings {note}"), &body);

    // Every rule ships its own limits. They are the difference between a
    // finding worth acting on and one worth ignoring, so they travel with it -
    // but only for the rules actually in play.
    let rules: String = catalogue
        .iter()
        .filter(|r| rule.is_none() || rule == Some(jstr(r, "rule").as_str()))
        .map(|r| {
            format!(
                "{} ({}) - {}\n  evidence: {}\n  limits: {}\n",
                jstr(r, "rule"),
                jstr(r, "severity"),
                jstr(r, "what"),
                jstr(r, "evidence"),
                jstr(r, "limits"),
            )
        })
        .collect();
    md_section(&mut out, "rules", &rules);
    out.push_str(&format!("\n{}\n", jstr(v, "note")));
    Ok(out)
}

pub(super) const HOT_VIEWS: &[&str] = &[
    "most_called",
    "widest",
    "most_complex",
    "deepest_chains",
    "cycles",
];

pub(super) fn md_hot(v: &Value, view: Option<&str>, page: Page) -> String {
    let mut out = String::from("# hot paths\n");
    let wanted: Vec<&str> = match view {
        Some(x) => vec![x],
        None => HOT_VIEWS.to_vec(),
    };
    for name in wanted {
        let rows = jarr(v, name);
        let (window, note) = page.apply(&rows);
        let body: String = window
            .iter()
            .map(|r| match name {
                "deepest_chains" => format!(
                    "depth {} ({} call sites): {}\n",
                    jnum(r, "depth"),
                    jnum(r, "call_sites"),
                    jarr(r, "chain")
                        .iter()
                        .map(|c| jstr(c, "name"))
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ),
                "cycles" => format!(
                    "{}\n",
                    jarr(r, "chain")
                        .iter()
                        .map(|c| jstr(c, "name"))
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ),
                _ => format!(
                    "{} {} callers={} sites={} calls={} cx={} loops={} lines={}{}\n",
                    at(r),
                    jstr(r, "name"),
                    jnum(r, "callers"),
                    jnum(r, "call_sites"),
                    jnum(r, "calls"),
                    jnum(r, "complexity"),
                    jnum(r, "loop_depth"),
                    jnum(r, "lines"),
                    if jbool(r, "recursive") { " recursive" } else { "" },
                ),
            })
            .collect();
        md_section(&mut out, &format!("{} {note}", name.replace('_', " ")), &body);
    }
    out.push_str(&format!("\n{}\n", jstr(v, "note")));
    out
}

pub(super) fn md_services(v: &Value, only: Option<&str>, page: Page) -> String {
    let mut out = format!("# services\nsource: {}\n", jstr(v, "source"));
    let svcs = jarr(v, "services");
    let body: String = svcs
        .iter()
        .filter(|s| only.is_none() || only == Some(jstr(s, "name").as_str()))
        .map(|s| {
            format!(
                "{} - {} file(s), {} function(s) [{}]\n",
                svc(&jstr(s, "name")),
                jnum(s, "files"),
                jnum(s, "funcs"),
                jnames(s, "globs"),
            )
        })
        .collect();
    md_section(&mut out, &format!("services ({})", svcs.len()), &body);

    let edges: Vec<Value> = jarr(v, "edges")
        .into_iter()
        .filter(|e| {
            only.is_none()
                || only == Some(jstr(e, "from").as_str())
                || only == Some(jstr(e, "to").as_str())
        })
        .collect();
    let (window, note) = page.apply(&edges);
    let body: String = window
        .iter()
        .map(|e| {
            let mut tags = Vec::new();
            if jbool(e, "declared") {
                tags.push("declared");
            }
            if jbool(e, "detected") {
                tags.push("detected");
            }
            if jbool(e, "declared") && !jbool(e, "detected") {
                tags.push("no calls found");
            }
            let mut l = format!(
                "{} -> {} [{}] {} call site(s)\n",
                svc(&jstr(e, "from")),
                svc(&jstr(e, "to")),
                tags.join(", "),
                jnum(e, "count"),
            );
            // the call sites are the drill-down: what actually carries the hop
            for s in jarr(e, "sites").iter().take(6) {
                l.push_str(&format!(
                    "  {}:{} {} -> {} ({}:{})\n",
                    jstr(s, "caller_file"),
                    jnum(s, "caller_line"),
                    jstr(s, "caller"),
                    jstr(s, "symbol"),
                    jstr(s, "target_file"),
                    jnum(s, "target_line"),
                ));
            }
            l
        })
        .collect();
    md_section(&mut out, &format!("edges {note}"), &body);

    let unassigned = jnames(v, "unassigned_files");
    if !unassigned.is_empty() && only.is_none() {
        md_section(&mut out, "unassigned files", &format!("{unassigned}\n"));
    }
    out
}
