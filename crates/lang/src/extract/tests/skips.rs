use super::*;

// `ccc:` has to be written as a directive, not merely contained: none of
// these withdraws the file it opens.
#[test]
fn prose_and_urls_are_not_directives() {
    for src in [
        "// see http://example.com/ccc:skip for details\nfn f() {}\n",
        "// notccc:skip\nfn f() {}\n",
        "// ccc:whatever\nfn f() {}\n",
    ] {
        let ex = extract(Language::Rust, src).unwrap_or_else(|| panic!("withdrawn: {src}"));
        assert_eq!(ex.funcs.len(), 1, "{src}");
    }
}

// `ccc:skip` at the very top withdraws the file, in every comment syntax.
#[test]
fn skip_at_the_top_withdraws_the_file_in_every_language() {
    for (lang, src) in [
        (Language::Rust, "// ccc:skip\npub fn a() {}\npub fn b() {}\n"),
        (Language::Go, "// ccc:skip\npackage p\n\nfunc A() {}\n"),
        (Language::Python, "# ccc:skip\ndef a():\n    return 1\n"),
        (Language::TypeScript, "// ccc:skip generated\nexport function a() {}\n"),
        (Language::JavaScript, "/* ccc:skip */\nfunction a() {}\n"),
    ] {
        assert!(extract(lang, src).is_none(), "{lang:?}");
    }
}

// Directly above a definition it withdraws only that definition: the
// function, its calls, and its slot as a call target.
#[test]
fn skip_above_a_definition_withdraws_only_it() {
    let src = "pub fn kept() {\n    helper();\n}\n\n\
               // ccc:skip\npub fn dropped() {\n    helper();\n}\n\n\
               pub fn helper() {}\n";
    let ex = extract(Language::Rust, src).expect("parse");
    let names: Vec<&str> = ex.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["kept", "helper"]);
    assert!(ex.refs.iter().any(|r| r.caller == "kept"));
    assert!(!ex.refs.iter().any(|r| r.caller == "dropped"));
    assert!(ex.calls.iter().all(|c| c.caller != "dropped"));
}

// A skipped function is not a call target either: calls to it stay loose
// instead of resolving to a definition the analysis no longer has.
#[test]
fn calls_to_a_skipped_function_do_not_resolve() {
    let src = "pub fn caller() {\n    hidden();\n}\n\n\
               // ccc:skip\npub fn hidden() {}\n";
    let ex = extract(Language::Rust, src).expect("parse");
    assert!(!ex.refs.iter().any(|r| r.target_name == "hidden"));
    // the loose form survives - `changes` may still match it elsewhere
    assert!(ex.calls.iter().any(|c| c.name == "hidden"));
}

// Attribute and decorator lines may sit between the marker and the
// definition; a blank line detaches it and makes it file-wide.
#[test]
fn skip_reaches_through_attributes_but_not_blank_lines() {
    let through = "pub fn kept() {}\n\n\
                   // ccc:skip\n#[inline]\npub fn dropped() {}\n";
    let ex = extract(Language::Rust, through).expect("parse");
    let names: Vec<&str> = ex.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["kept"]);

    let detached = "pub fn kept() {}\n\n// ccc:skip\n\npub fn other() {}\n";
    assert!(extract(Language::Rust, detached).is_none());
}

// Inside a body the marker withdraws the function it sits in.
#[test]
fn skip_inside_a_body_withdraws_that_function() {
    let src = "pub fn kept() {}\n\n\
               pub fn dropped() {\n    // ccc:skip\n    let _ = 1;\n}\n";
    let ex = extract(Language::Rust, src).expect("parse");
    let names: Vec<&str> = ex.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["kept"]);
}

// Not a directive: prose around the marker, or a different word after the
// prefix.
#[test]
fn skip_lookalikes_are_not_directives() {
    for src in [
        "// see http://x/ccc:skip\npub fn a() {}\n",
        "// ccc:skipped\npub fn a() {}\n",
    ] {
        let ex = extract(Language::Rust, src).expect("parse");
        assert!(ex.funcs.iter().any(|f| f.name == "a"), "{src}");
    }
}

// Python decorators sit between the marker and the `def` and must not
// detach it.
#[test]
fn skip_reaches_through_python_decorators() {
    let src = "def kept():\n    return 1\n\n\
               # ccc:skip\n@staticmethod\ndef dropped():\n    return 2\n";
    let ex = extract(Language::Python, src).expect("parse");
    let names: Vec<&str> = ex.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["kept"]);
}

// Documentation quotes a directive in backticks. A quoted one is prose, or
// the comment explaining `ccc:skip` would withdraw the very code it sits on.
#[test]
fn a_quoted_directive_is_prose() {
    let src = "fn first() {}\n// prose is allowed - `// ccc:skip generated` - so say why\nfn kept() { reached(); }\n// see `ccc:calls http billing.charge`\nfn also_kept() {}\n";
    let ex = extract_with(Language::Rust, src, true).unwrap();
    let names: Vec<&str> = ex.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["first", "kept", "also_kept"]);
    assert!(ex.withdrawn.is_empty());
    // the same words unquoted are still a directive
    assert!(extract_with(Language::Rust, "// ccc:skip generated\nfn gone() {}\n", true).is_none());
}

// `--ignore-skip` reads every marker as an ordinary comment: what it would
// withdraw - a whole file, one function - is mapped like the rest.
#[test]
fn ignoring_skips_maps_what_they_would_withdraw() {
    let whole = "// ccc:skip\nfn hidden() {}\n";
    assert!(extract_with(Language::Rust, whole, true).is_none());
    assert_eq!(extract_with(Language::Rust, whole, false).unwrap().funcs[0].name, "hidden");

    let one = "fn a() {}\n// ccc:skip\nfn b() { c(); }\n";
    let honoured = extract_with(Language::Rust, one, true).unwrap();
    assert_eq!(honoured.funcs.len(), 1);
    assert_eq!(honoured.withdrawn, vec![(3, 3)]);
    let ignored = extract_with(Language::Rust, one, false).unwrap();
    assert_eq!(ignored.funcs.len(), 2);
    assert!(ignored.withdrawn.is_empty());
    assert!(ignored.calls.iter().any(|c| c.name == "c"));
}
