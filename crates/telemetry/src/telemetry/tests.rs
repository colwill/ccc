use super::*;
use std::collections::BTreeSet;
use std::fs;

fn one(lang: Language, rel: &str, src: &str) -> Metric {
    let got = collect_file(lang, rel, src);
    assert_eq!(got.len(), 1, "{rel}: expected one metric, got {got:?}");
    got.into_iter().next().expect("checked above")
}

fn facts(m: &Metric) -> (String, &'static str, String, String, String) {
    (
        m.name.clone(),
        m.instrument.label(),
        m.value_type.clone(),
        m.unit.clone(),
        m.description.clone(),
    )
}

// The point of the pass: one metric expressed in six bindings is one metric, so a monorepo with a Go
// service and a TypeScript front end gets one comparable answer rather than two shapes.
#[test]
fn every_binding_reads_the_same_metric_the_same_way() {
    let rust = one(
        Language::Rust,
        "src/m.rs",
        "fn go() {\n  let c = meter.u64_counter(\"http.server.requests\")\n\
         .with_unit(\"1\").with_description(\"requests served\").build();\n}\n",
    );
    assert_eq!(
        facts(&rust),
        (
            "http.server.requests".into(),
            "counter",
            "u64".into(),
            "1".into(),
            "requests served".into()
        )
    );

    let go = one(
        Language::Go,
        "src/m.go",
        "package m\nfunc go() {\n  c, _ := meter.Int64Counter(\"http.server.requests\", \
         metric.WithUnit(\"1\"), metric.WithDescription(\"requests served\"))\n}\n",
    );
    assert_eq!(
        facts(&go),
        (
            "http.server.requests".into(),
            "counter",
            "int64".into(),
            "1".into(),
            "requests served".into()
        )
    );

    let py = one(
        Language::Python,
        "src/m.py",
        "c = meter.create_counter(\"http.server.requests\", unit=\"1\", \
         description=\"requests served\")\n",
    );
    assert_eq!(
        facts(&py),
        (
            "http.server.requests".into(),
            "counter",
            // python names no type, and a type this pass cannot see is not
            // one it invents
            String::new(),
            "1".into(),
            "requests served".into()
        )
    );

    let ts = one(
        Language::TypeScript,
        "src/m.ts",
        "const c = meter.createCounter('http.server.requests', \
         { description: 'requests served', unit: '1' });\n",
    );
    assert_eq!(
        facts(&ts),
        (
            "http.server.requests".into(),
            "counter",
            String::new(),
            "1".into(),
            "requests served".into()
        )
    );
}

// The two bindings that take these by position disagree about the order, so
// reading one with the other's rule silently swaps a unit for a sentence.
#[test]
fn the_positional_bindings_disagree_about_order_and_both_are_honoured() {
    let cs = one(
        Language::CSharp,
        "src/M.cs",
        "class M { static readonly Counter<long> C = \
         Meter.CreateCounter<long>(\"http.server.requests\", \"1\", \"requests served\"); }\n",
    );
    assert_eq!(
        facts(&cs),
        (
            "http.server.requests".into(),
            "counter",
            // the generic argument is the value type C# does not put in the name
            "long".into(),
            "1".into(),
            "requests served".into()
        )
    );

    let cpp = one(
        Language::Cpp,
        "src/m.cc",
        "void go() { auto c = meter->CreateUInt64Counter(\"http.server.requests\", \
         \"requests served\", \"1\"); }\n",
    );
    assert_eq!(
        facts(&cpp),
        (
            "http.server.requests".into(),
            "counter",
            "uint64".into(),
            "1".into(),
            "requests served".into()
        )
    );
}

#[test]
fn an_instrument_is_matched_whole_rather_than_by_the_word_it_ends_in() {
    let m = one(
        Language::Go,
        "src/m.go",
        "package m\nfunc go() { q, _ := meter.Int64UpDownCounter(\"queue.depth\") }\n",
    );
    assert_eq!(m.instrument, Instrument::UpDownCounter);
    assert_eq!(m.value_type, "int64");

    // and a method that merely reads like one is not an instrument
    assert!(collect_file(
        Language::Rust,
        "src/m.rs",
        "fn go() { let c = meter.counter(\"nope\"); }\n",
    )
    .is_empty());
}

#[test]
fn a_name_assembled_at_runtime_is_skipped_rather_than_guessed_at() {
    let got = collect_file(
        Language::Rust,
        "src/m.rs",
        "fn go() {\n  let a = meter.u64_counter(name).build();\n\
         \x20 let b = meter.u64_counter(format!(\"{prefix}.hits\")).build();\n}\n",
    );
    assert!(got.is_empty(), "got {got:?}");
}

// A unit given as a constant leaves the next literal in the chain belonging to something else entirely,
// and reporting that as the unit is worse than reporting no unit at all.
#[test]
fn a_unit_that_is_not_a_literal_is_left_empty() {
    let m = one(
        Language::Rust,
        "src/m.rs",
        "fn go() { let c = meter.f64_histogram(\"latency\").with_unit(MILLIS)\
         .with_description(\"how long\").build(); }\n",
    );
    assert_eq!(m.unit, "");
    assert_eq!(m.description, "how long");
}

#[test]
fn a_metric_a_test_creates_is_a_fixture_not_a_surface() {
    assert!(collect_file(
        Language::Rust,
        "src/m.rs",
        "#[test]\nfn test_charges() { let c = meter.u64_counter(\"fixture.hits\").build(); }\n",
    )
    .is_empty());
    assert!(collect_file(
        Language::Rust,
        "src/m.rs",
        "mod tests {\n  fn helper() { let c = meter.u64_counter(\"fixture.hits\").build(); }\n}\n",
    )
    .is_empty());
}

fn metric(name: &str, ins: Instrument, ty: &str, unit: &str, file: &str, func: &str) -> Metric {
    Metric {
        name: name.into(),
        instrument: ins,
        value_type: ty.into(),
        unit: unit.into(),
        description: String::new(),
        sites: vec![Site {
            file: file.into(),
            line: 1,
            function: func.into(),
            language: "rust".into(),
        }],
    }
}

fn side(ms: &[Metric]) -> BTreeMap<String, Metric> {
    ms.iter().map(|m| (m.name.clone(), m.clone())).collect()
}

fn kinds(base: &[Metric], head: &[Metric]) -> BTreeMap<String, MetricChangeKind> {
    diff(&side(base), &side(head))
        .into_iter()
        .map(|c| (c.name.clone(), c.kind))
        .collect()
}

#[test]
fn every_row_of_the_change_table() {
    use Instrument::{Counter, Histogram};
    let base = vec![
        metric("gone", Counter, "u64", "1", "a.rs", "a"),
        metric("reshaped", Counter, "u64", "1", "b.rs", "b"),
        metric("retyped", Counter, "u64", "1", "c.rs", "c"),
        metric("rescaled", Histogram, "f64", "ms", "d.rs", "d"),
        metric("still", Counter, "u64", "1", "e.rs", "e"),
    ];
    let mut described = metric("described", Counter, "u64", "1", "f.rs", "f");
    described.description = "before".into();
    let head = vec![
        metric("arrived", Counter, "u64", "1", "z.rs", "z"),
        metric("reshaped", Histogram, "u64", "1", "b.rs", "b"),
        metric("retyped", Counter, "f64", "1", "c.rs", "c"),
        metric("rescaled", Histogram, "f64", "s", "d.rs", "d"),
        metric("still", Counter, "u64", "1", "e.rs", "e"),
    ];
    let mut base = base;
    let mut head = head;
    base.push(described.clone());
    described.description = "after".into();
    head.push(described);

    let got = kinds(&base, &head);
    assert_eq!(got.get("arrived"), Some(&MetricChangeKind::Added));
    assert_eq!(got.get("gone"), Some(&MetricChangeKind::Removed));
    assert_eq!(
        got.get("reshaped"),
        Some(&MetricChangeKind::InstrumentChanged)
    );
    assert_eq!(got.get("retyped"), Some(&MetricChangeKind::TypeChanged));
    assert_eq!(got.get("rescaled"), Some(&MetricChangeKind::UnitChanged));
    assert_eq!(
        got.get("described"),
        Some(&MetricChangeKind::DescriptionChanged)
    );
    // an untouched metric is not a change, and must not be reported as one
    assert!(!got.contains_key("still"));

    // and only the ones a query cannot survive are breaking
    let breaking: BTreeSet<String> = diff(&side(&base), &side(&head))
        .into_iter()
        .filter(|c| c.breaking)
        .map(|c| c.name)
        .collect();
    assert_eq!(
        breaking,
        ["gone", "rescaled", "reshaped", "retyped"]
            .iter()
            .map(|s| s.to_string())
            .collect::<BTreeSet<String>>()
    );
}

#[test]
fn a_metric_that_only_moved_file_is_not_a_change() {
    let base = [metric("hits", Instrument::Counter, "u64", "1", "old.rs", "f")];
    let head = [metric("hits", Instrument::Counter, "u64", "1", "new.rs", "g")];
    assert!(kinds(&base, &head).is_empty());
}

#[test]
fn a_rename_is_paired_only_when_the_pairing_is_unambiguous() {
    use Instrument::Counter;
    // one out, one in, same instrument in the same function: a rename
    let base = [metric("hits", Counter, "u64", "1", "a.rs", "install")];
    let head = [metric("cache.hits", Counter, "u64", "1", "a.rs", "install")];
    let got = diff(&side(&base), &side(&head));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].kind, MetricChangeKind::Renamed);
    assert_eq!(got[0].was, "hits");
    assert_eq!(got[0].name, "cache.hits");
    assert!(got[0].breaking);

    // two out and two in under the same key: which became which is a guess,
    // and a wrong guess hides a real deletion
    let base = [
        metric("a", Counter, "u64", "1", "a.rs", "install"),
        metric("b", Counter, "u64", "1", "a.rs", "install"),
    ];
    let head = [
        metric("c", Counter, "u64", "1", "a.rs", "install"),
        metric("d", Counter, "u64", "1", "a.rs", "install"),
    ];
    let got = kinds(&base, &head);
    assert_eq!(got.get("a"), Some(&MetricChangeKind::Removed));
    assert_eq!(got.get("b"), Some(&MetricChangeKind::Removed));
    assert_eq!(got.get("c"), Some(&MetricChangeKind::Added));
    assert_eq!(got.get("d"), Some(&MetricChangeKind::Added));

    // a different instrument is a different metric, not a renamed one
    let base = [metric("hits", Counter, "u64", "1", "a.rs", "install")];
    let head = [metric(
        "duration",
        Instrument::Histogram,
        "u64",
        "1",
        "a.rs",
        "install",
    )];
    let got = kinds(&base, &head);
    assert_eq!(got.get("hits"), Some(&MetricChangeKind::Removed));
    assert_eq!(got.get("duration"), Some(&MetricChangeKind::Added));
}

#[test]
fn one_name_created_twice_is_one_metric_with_two_sites() {
    let mut out = BTreeMap::new();
    merge(
        &mut out,
        metric("hits", Instrument::Counter, "u64", "1", "b.rs", "f"),
    );
    merge(
        &mut out,
        metric("hits", Instrument::Counter, "u64", "1", "a.rs", "g"),
    );
    assert_eq!(out.len(), 1);
    let m = &out["hits"];
    assert_eq!(m.sites.len(), 2);
    // sorted, so the two sides of a branch cannot disagree about which site
    // the facts came from
    assert_eq!(m.sites[0].file, "a.rs");
}

fn run(dir: &Path, cmd: &[&str]) {
    let out = Command::new(cmd[0])
        .args(&cmd[1..])
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("running {cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit_all(dir: &Path, msg: &str) {
    run(dir, &["git", "add", "-A"]);
    run(
        dir,
        &[
            "git",
            "-c",
            "user.name=telemetry-test",
            "-c",
            "user.email=telemetry@test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            msg,
        ],
    );
}

fn rev_head(dir: &Path) -> String {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .expect("git rev-parse");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn telemetry_end_to_end_git() {
    let dir = std::env::temp_dir().join(format!("ccc-telemetry-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    run(&dir, &["git", "init", "-q"]);

    fs::write(
        dir.join("src/metrics.rs"),
        "use opentelemetry::global;\n\
         pub fn install() {\n\
         \x20   let c = meter.u64_counter(\"billing.charges\").with_unit(\"1\").build();\n\
         \x20   let h = meter.f64_histogram(\"billing.latency\").with_unit(\"ms\").build();\n\
         }\n",
    )
    .expect("write");
    // a file that never names the API is never read, so its `createCounter`
    // is its own business
    fs::write(
        dir.join("src/ui.ts"),
        "const meter = ours();\nexport const c = meter.createCounter('ui.clicks');\n",
    )
    .expect("write");
    commit_all(&dir, "base");
    let base_sha = rev_head(&dir);

    fs::write(
        dir.join("src/metrics.rs"),
        "use opentelemetry::global;\n\
         pub fn install() {\n\
         \x20   let c = meter.u64_counter(\"billing.charges.total\").with_unit(\"1\").build();\n\
         \x20   let h = meter.f64_histogram(\"billing.latency\").with_unit(\"s\").build();\n\
         }\n",
    )
    .expect("write");
    commit_all(&dir, "branch");
    let head_sha = rev_head(&dir);

    let r = analyse(
        &dir,
        &TelemetryOptions {
            base_sha: &base_sha,
            head_sha: &head_sha,
            worktree: false,
        },
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.instrumented);
    // `ui.clicks` is not in the surface: the file never names OpenTelemetry
    assert_eq!(r.counts.metrics, 2, "{:?}", r.metrics);
    let by: BTreeMap<&str, &MetricChange> =
        r.changes.iter().map(|c| (c.name.as_str(), c)).collect();
    assert_eq!(
        by["billing.charges.total"].kind,
        MetricChangeKind::Renamed
    );
    assert_eq!(by["billing.charges.total"].was, "billing.charges");
    assert_eq!(by["billing.latency"].kind, MetricChangeKind::UnitChanged);
    assert_eq!(by["billing.latency"].detail, vec!["unit ms -> s"]);
    assert_eq!(r.counts.breaking, 2);

    // an uncommitted edit is invisible to the committed view a CI run wants,
    // and is the whole point of the other one
    fs::write(
        dir.join("src/edge.py"),
        "from opentelemetry import metrics\nq = meter.create_counter(\"edge.queued\")\n",
    )
    .expect("write");
    let committed = analyse(
        &dir,
        &TelemetryOptions {
            base_sha: &base_sha,
            head_sha: &head_sha,
            worktree: false,
        },
    );
    assert_eq!(committed.counts.metrics, 2);
    let live = analyse(
        &dir,
        &TelemetryOptions {
            base_sha: &base_sha,
            head_sha: &head_sha,
            worktree: true,
        },
    );
    assert_eq!(live.counts.metrics, 3);
    assert_eq!(live.counts.added, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_side_that_could_not_be_read_reports_nothing_rather_than_deletions() {
    let dir = std::env::temp_dir().join(format!("ccc-telemetry-nogit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    // no repository, so neither side can be read at all
    let r = analyse(
        &dir,
        &TelemetryOptions {
            base_sha: "deadbeef",
            head_sha: "deadbeef",
            worktree: false,
        },
    );
    assert!(r.error.is_some());
    assert!(r.changes.is_empty());
    assert!(!r.instrumented);
    // "we could not look" is not "nothing moved"
    assert!(r.gates());
    let _ = fs::remove_dir_all(&dir);
}
