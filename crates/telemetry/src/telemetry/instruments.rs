use super::{Instrument, Metric, Site, MAX_STATEMENT, STATEMENT_DEPTH};
use crate::conventions::is_test_fn_name;
use crate::languages::Language;
use crate::syntax::{is_string_kind, rightmost, unquote};
use tree_sitter::{Node, Parser};

// The instrument constructors the OpenTelemetry metric APIs expose, keyed on
// the method name exactly as each binding spells it, with the value type that
// name encodes. Matched whole rather than by prefix or suffix: `Int64Counter`
// is a substring of `Int64UpDownCounter` at one end and of nothing at the
// other, and a loose rule folds the two together.
const INSTRUMENTS: &[(&str, Instrument, &str)] = &[
    // rust - opentelemetry::metrics::Meter
    ("u64_counter", Instrument::Counter, "u64"),
    ("f64_counter", Instrument::Counter, "f64"),
    ("u64_observable_counter", Instrument::ObservableCounter, "u64"),
    ("f64_observable_counter", Instrument::ObservableCounter, "f64"),
    ("i64_up_down_counter", Instrument::UpDownCounter, "i64"),
    ("f64_up_down_counter", Instrument::UpDownCounter, "f64"),
    (
        "i64_observable_up_down_counter",
        Instrument::ObservableUpDownCounter,
        "i64",
    ),
    (
        "f64_observable_up_down_counter",
        Instrument::ObservableUpDownCounter,
        "f64",
    ),
    ("u64_histogram", Instrument::Histogram, "u64"),
    ("f64_histogram", Instrument::Histogram, "f64"),
    ("u64_gauge", Instrument::Gauge, "u64"),
    ("i64_gauge", Instrument::Gauge, "i64"),
    ("f64_gauge", Instrument::Gauge, "f64"),
    ("u64_observable_gauge", Instrument::ObservableGauge, "u64"),
    ("i64_observable_gauge", Instrument::ObservableGauge, "i64"),
    ("f64_observable_gauge", Instrument::ObservableGauge, "f64"),
    // go - go.opentelemetry.io/otel/metric
    ("Int64Counter", Instrument::Counter, "int64"),
    ("Float64Counter", Instrument::Counter, "float64"),
    ("Int64UpDownCounter", Instrument::UpDownCounter, "int64"),
    ("Float64UpDownCounter", Instrument::UpDownCounter, "float64"),
    ("Int64Histogram", Instrument::Histogram, "int64"),
    ("Float64Histogram", Instrument::Histogram, "float64"),
    ("Int64Gauge", Instrument::Gauge, "int64"),
    ("Float64Gauge", Instrument::Gauge, "float64"),
    ("Int64ObservableCounter", Instrument::ObservableCounter, "int64"),
    (
        "Float64ObservableCounter",
        Instrument::ObservableCounter,
        "float64",
    ),
    (
        "Int64ObservableUpDownCounter",
        Instrument::ObservableUpDownCounter,
        "int64",
    ),
    (
        "Float64ObservableUpDownCounter",
        Instrument::ObservableUpDownCounter,
        "float64",
    ),
    ("Int64ObservableGauge", Instrument::ObservableGauge, "int64"),
    ("Float64ObservableGauge", Instrument::ObservableGauge, "float64"),
    // python - opentelemetry.metrics.Meter
    ("create_counter", Instrument::Counter, ""),
    ("create_up_down_counter", Instrument::UpDownCounter, ""),
    ("create_histogram", Instrument::Histogram, ""),
    ("create_gauge", Instrument::Gauge, ""),
    ("create_observable_counter", Instrument::ObservableCounter, ""),
    (
        "create_observable_up_down_counter",
        Instrument::ObservableUpDownCounter,
        "",
    ),
    ("create_observable_gauge", Instrument::ObservableGauge, ""),
    // javascript / typescript - @opentelemetry/api
    ("createCounter", Instrument::Counter, ""),
    ("createUpDownCounter", Instrument::UpDownCounter, ""),
    ("createHistogram", Instrument::Histogram, ""),
    ("createGauge", Instrument::Gauge, ""),
    ("createObservableCounter", Instrument::ObservableCounter, ""),
    (
        "createObservableUpDownCounter",
        Instrument::ObservableUpDownCounter,
        "",
    ),
    ("createObservableGauge", Instrument::ObservableGauge, ""),
    // c# - System.Diagnostics.Metrics.Meter, which is what OpenTelemetry .NET
    // collects from. The value type is a generic argument, read separately
    ("CreateCounter", Instrument::Counter, ""),
    ("CreateUpDownCounter", Instrument::UpDownCounter, ""),
    ("CreateHistogram", Instrument::Histogram, ""),
    ("CreateGauge", Instrument::Gauge, ""),
    ("CreateObservableCounter", Instrument::ObservableCounter, ""),
    (
        "CreateObservableUpDownCounter",
        Instrument::ObservableUpDownCounter,
        "",
    ),
    ("CreateObservableGauge", Instrument::ObservableGauge, ""),
    // c++ - opentelemetry::metrics::Meter, where the type is in the name
    ("CreateUInt64Counter", Instrument::Counter, "uint64"),
    ("CreateDoubleCounter", Instrument::Counter, "double"),
    ("CreateInt64UpDownCounter", Instrument::UpDownCounter, "int64"),
    ("CreateDoubleUpDownCounter", Instrument::UpDownCounter, "double"),
    ("CreateUInt64Histogram", Instrument::Histogram, "uint64"),
    ("CreateDoubleHistogram", Instrument::Histogram, "double"),
    ("CreateInt64Gauge", Instrument::Gauge, "int64"),
    ("CreateDoubleGauge", Instrument::Gauge, "double"),
    (
        "CreateInt64ObservableCounter",
        Instrument::ObservableCounter,
        "int64",
    ),
    (
        "CreateDoubleObservableCounter",
        Instrument::ObservableCounter,
        "double",
    ),
    (
        "CreateInt64ObservableUpDownCounter",
        Instrument::ObservableUpDownCounter,
        "int64",
    ),
    (
        "CreateDoubleObservableUpDownCounter",
        Instrument::ObservableUpDownCounter,
        "double",
    ),
    (
        "CreateInt64ObservableGauge",
        Instrument::ObservableGauge,
        "int64",
    ),
    (
        "CreateDoubleObservableGauge",
        Instrument::ObservableGauge,
        "double",
    ),
];

fn instrument_of(method: &str) -> Option<(Instrument, &'static str)> {
    INSTRUMENTS
        .iter()
        .find(|(m, _, _)| *m == method)
        .map(|(_, i, t)| (*i, *t))
}

// The two bindings that take the unit and the description by position, and disagree about the order.
// Everywhere else they are named, so nothing is read out of position there.
fn positional(lang: Language) -> Option<(usize, usize)> {
    match lang {
        // CreateCounter<T>(name, unit, description)
        Language::CSharp => Some((1, 2)),
        // CreateUInt64Counter(name, description, unit)
        Language::Cpp | Language::C => Some((2, 1)),
        _ => None,
    }
}

pub(super) fn collect_file(lang: Language, rel: &str, src: &str) -> Vec<Metric> {
    let mut parser = Parser::new();
    if parser.set_language(&lang.ts_language()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk(tree.root_node(), src, lang, rel, "<top>", false, &mut out);
    out
}

fn walk(
    node: Node,
    src: &str,
    lang: Language,
    rel: &str,
    function: &str,
    in_test: bool,
    out: &mut Vec<Metric>,
) {
    let kind = node.kind();

    // entering a function renames the scope every site below it reports
    let mut scope = function.to_string();
    let mut test_scope = in_test;
    if lang.func_kinds().contains(&kind) {
        if let Some(name) = node.child_by_field_name("name").and_then(|n| text_of(n, src)) {
            test_scope = test_scope || is_test_fn_name(&name);
            scope = name;
        }
    }
    if lang.module_kinds().contains(&kind) {
        if let Some(name) = node.child_by_field_name("name").and_then(|n| text_of(n, src)) {
            let n = name.to_ascii_lowercase();
            test_scope = test_scope || n == "tests" || n == "test";
        }
    }

    if !test_scope && lang.call_kinds().contains(&kind) {
        if let Some(m) = creation(node, src, lang, rel, &scope) {
            out.push(m);
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, src, lang, rel, &scope, test_scope, out);
    }
}

// One call node, if it creates an instrument. The metric's name is its first literal argument in every
// binding; a name assembled at runtime cannot be reported, so it is skipped rather than guessed at.
fn creation(node: Node, src: &str, lang: Language, rel: &str, scope: &str) -> Option<Metric> {
    let callee = node
        .child_by_field_name("function")
        .and_then(|n| text_of(n, src))
        .or_else(|| node.child(0).and_then(|n| text_of(n, src)))
        .unwrap_or_default();
    let method = rightmost(&callee);
    // `CreateCounter<long>` is the method plus the value type it was asked for
    let (method, generic) = match method.split_once('<') {
        Some((m, g)) => (m, g.trim_end_matches('>').trim().to_string()),
        None => (method, String::new()),
    };
    let (instrument, typed) = instrument_of(method)?;

    let args = string_args(node, src);
    let name = args.iter().flatten().next()?.clone();
    if name.is_empty() {
        return None;
    }

    let stmt = statement_of(node, src, lang);
    let mut unit = scrape(&stmt, UNIT_KEYS);
    let mut description = scrape(&stmt, DESCRIPTION_KEYS);
    if let Some((u, d)) = positional(lang) {
        if unit.is_empty() {
            unit = args.get(u).cloned().flatten().unwrap_or_default();
        }
        if description.is_empty() {
            description = args.get(d).cloned().flatten().unwrap_or_default();
        }
    }

    Some(Metric {
        name,
        instrument,
        value_type: if typed.is_empty() {
            generic
        } else {
            typed.to_string()
        },
        unit,
        description,
        sites: vec![Site {
            file: rel.to_string(),
            line: node.start_position().row + 1,
            function: scope.to_string(),
            language: lang.as_str().to_string(),
        }],
    })
}

// The call's arguments in order, each one the literal it is or None for
// anything else, so a position can be read without losing count of it.
fn string_args(node: Node, src: &str) -> Vec<Option<String>> {
    let mut find = node.walk();
    let list = node.child_by_field_name("arguments").or_else(|| {
        node.children(&mut find)
            .find(|c| c.kind().contains("argument"))
    });
    let Some(list) = list else {
        return Vec::new();
    };
    let mut cursor = list.walk();
    list.named_children(&mut cursor).map(|c| literal_of(c, src)).collect()
}

// The literal an argument is, if it is one, stepping through a one-child wrapper (C#'s `argument`, parens).
// A node with two children is a named argument or a call; descending would read a value out of position.
fn literal_of(node: Node, src: &str) -> Option<String> {
    let mut cur = node;
    for _ in 0..2 {
        if is_string_kind(cur.kind()) {
            return Some(unquote(&text_of(cur, src)?));
        }
        if cur.named_child_count() != 1 {
            return None;
        }
        cur = cur.named_child(0)?;
    }
    None
}

// The statement a creation sits in, where a fluent API leaves unit and description (`.with_unit("ms")`).
// Walks up the chain's expression nodes, stopping before a block or function that would swallow the body.
fn statement_of(node: Node, src: &str, lang: Language) -> String {
    let mut best = node;
    let mut cur = node;
    for _ in 0..STATEMENT_DEPTH {
        let Some(parent) = cur.parent() else { break };
        let k = parent.kind();
        if is_body_kind(k) || lang.func_kinds().contains(&k) {
            break;
        }
        best = parent;
        cur = parent;
        if k.ends_with("_statement") || k.ends_with("_declaration") {
            break;
        }
    }
    truncate(&text_of(best, src).unwrap_or_default(), MAX_STATEMENT)
}

fn is_body_kind(kind: &str) -> bool {
    matches!(
        kind,
        "block"
            | "statement_block"
            | "compound_statement"
            | "declaration_list"
            | "field_declaration_list"
            | "source_file"
            | "program"
            | "module"
            | "translation_unit"
    )
}

// Every binding puts the unit and the description behind a different spelling -
// a fluent `.with_unit("ms")`, a Go option `metric.WithUnit("ms")`, a Python
// keyword `unit="ms"`, a JS object key. All of them put the value in a literal
// immediately after the word, so this finds the word and reads the next
// literal, rather than teaching the pass six argument grammars.
const UNIT_KEYS: &[&str] = &[
    "with_unit(",
    "withunit(",
    "setunit(",
    "unit=",
    "unit =",
    "unit:",
    "unit :",
    "\"unit\"",
    "'unit'",
];

const DESCRIPTION_KEYS: &[&str] = &[
    "with_description(",
    "withdescription(",
    "setdescription(",
    "description=",
    "description =",
    "description:",
    "description :",
    "\"description\"",
    "'description'",
];

fn scrape(stmt: &str, keys: &[&str]) -> String {
    let low = stmt.to_ascii_lowercase();
    let at = keys
        .iter()
        .filter_map(|k| find_word(&low, k).map(|i| i + k.len()))
        .min();
    let Some(at) = at else {
        return String::new();
    };
    // The value has to be the very next token. A unit passed as a constant -
    // `.with_unit(MILLIS)` - leaves the next literal in the chain belonging to
    // something else entirely, and reporting that as the unit is worse than
    // reporting no unit at all.
    let mut rest = stmt[at..].trim_start();
    while let Some(t) = rest.strip_prefix([':', '=']) {
        rest = t.trim_start();
    }
    let mut chars = rest.chars();
    let Some(quote) = chars.next().filter(|c| matches!(c, '"' | '\'' | '`')) else {
        return String::new();
    };
    let body = chars.as_str();
    match body.find(quote) {
        Some(end) => body[..end].to_string(),
        None => String::new(),
    }
}

// `unit=` must not match inside `runit=`, and `description:` must not be found
// by way of a longer word ending in it
fn find_word(hay: &str, needle: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let at = from + i;
        let before = hay[..at].chars().next_back();
        if !before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

fn text_of(node: Node, src: &str) -> Option<String> {
    src.get(node.byte_range()).map(|s| s.to_string())
}

fn truncate(s: &str, max: usize) -> String {
    let one_line = s.replace(['\n', '\r'], " ");
    if one_line.len() <= max {
        return one_line;
    }
    one_line.chars().take(max).collect()
}
