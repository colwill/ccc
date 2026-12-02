use super::{MetricChange, TelemetryReport};

fn headline(r: &TelemetryReport, base: &str) -> String {
    if !r.instrumented {
        return "telemetry: no OpenTelemetry instrument is created in this project".to_string();
    }
    if r.changes.is_empty() {
        return format!(
            "telemetry: {} metric(s), unchanged against {base}",
            r.counts.metrics
        );
    }
    let mut parts = Vec::new();
    for (n, label) in [
        (r.counts.added, "added"),
        (r.counts.removed, "removed"),
        (r.counts.renamed, "renamed"),
        (r.counts.modified, "modified"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {label}"));
        }
    }
    format!(
        "telemetry: {} metric(s), {} changed ({}) against {base}",
        r.counts.metrics,
        r.changes.len(),
        parts.join(", ")
    )
}

// where a change happened, head side first because that is where the fix goes
fn site_of(c: &MetricChange) -> String {
    let m = c.to.as_ref().or(c.from.as_ref());
    match m.and_then(|m| m.sites.first()) {
        Some(s) => format!("{}:{}", s.file, s.line),
        None => String::new(),
    }
}

fn instrument_of_change(c: &MetricChange) -> &'static str {
    match c.to.as_ref().or(c.from.as_ref()) {
        Some(m) => m.instrument.label(),
        None => "",
    }
}

// the `changes` text report's voice, appended to it
pub fn text(r: &TelemetryReport, base: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "{}", headline(r, base));
    if let Some(err) = &r.error {
        // an unread side would read as a wholesale deletion, so nothing is
        // reported rather than something wrong
        let _ = writeln!(out, "  not collected - {err}");
        return out;
    }
    if r.changes.is_empty() {
        return out;
    }
    let width = r
        .changes
        .iter()
        .map(|c| c.name.chars().count())
        .max()
        .unwrap_or(0)
        .min(48);
    let iw = r
        .changes
        .iter()
        .map(|c| instrument_of_change(c).len())
        .max()
        .unwrap_or(0);
    for c in &r.changes {
        let detail = if c.detail.is_empty() {
            String::new()
        } else {
            format!("  {}", c.detail.join(", "))
        };
        let _ = writeln!(
            out,
            "  {} {:width$}  {:iw$}  {}{detail}",
            c.kind.marker(),
            c.name,
            instrument_of_change(c),
            site_of(c)
        );
    }
    if r.counts.breaking > 0 {
        let _ = writeln!(
            out,
            "\n{} change(s) break a query written against {base} - a dashboard or an alert on \
             those names goes quiet rather than failing",
            r.counts.breaking
        );
    }
    out
}

// the same answer for an agent, in the tone `deps --markdown` uses
pub fn markdown(r: &TelemetryReport, base: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "# {}", headline(r, base));
    let _ = writeln!(
        out,
        "\nbase {} -> head {}",
        short(&r.base_sha),
        short(&r.head_sha)
    );
    if let Some(err) = &r.error {
        let _ = writeln!(out, "\nnot collected - {err}\n");
        return out;
    }
    if !r.instrumented {
        out.push_str(
            "\nNo file in this project creates an OpenTelemetry instrument, so there is no metric \
             surface to compare. A file is only read when it names the API, so an instrumentation \
             layer this pass cannot see is one that does not mention OpenTelemetry.\n",
        );
        return out;
    }
    if r.changes.is_empty() {
        out.push_str(
            "\nEvery metric this project defines carries the same name, instrument, type and unit \
             it did at the base. Attribute keys are not part of that comparison.\n",
        );
        return out;
    }

    let _ = write!(out, "\n## changes ({})\n", r.changes.len());
    for c in &r.changes {
        let detail = if c.detail.is_empty() {
            String::new()
        } else {
            format!(" - {}", c.detail.join(", "))
        };
        let _ = writeln!(
            out,
            "- {} `{}` ({}){detail} - {}",
            c.kind.label(),
            c.name,
            instrument_of_change(c),
            site_of(c)
        );
    }

    if r.counts.breaking == 0 {
        out.push_str("\nNothing here breaks a query written against the base.\n");
    } else {
        let _ = write!(
            out,
            "\n## breaking ({})\n\nA dashboard, alert or recording rule written against the base \
             will go quiet on these rather than fail loudly:\n",
            r.counts.breaking
        );
        for c in r.changes.iter().filter(|c| c.breaking) {
            let was = if c.was.is_empty() {
                String::new()
            } else {
                format!(" (was `{}`)", c.was)
            };
            let _ = writeln!(out, "- `{}`{was} - {}", c.name, c.kind.label());
        }
    }
    out.push_str(
        "\nThis compares metric names, instruments, value types, units and descriptions. It does \
         not follow an instrument to the sites that record on it, so a change to the attribute \
         keys a metric carries is not reported here.\n",
    );
    out
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(9)]
}
