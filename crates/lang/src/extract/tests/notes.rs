use super::*;

#[test]
fn note_marker_word_boundary() {
    // "notes" must not trigger, but a real TODO must
    let src = "// these are notes about the code\n\
               fn f() {}\n\
               // TODO: fix this\n\
               fn g() {}\n";
    let ex = extract(Language::Rust, src).unwrap();
    assert_eq!(ex.notes.len(), 1);
    assert!(ex.notes[0].text.contains("TODO"));
}

#[test]
fn note_marker_requires_a_colon() {
    // a marker word loose in prose is not an annotation, however it is
    // cased; an owner group between the marker and its colon still is.
    let src = "// a real TODO must be punctuated\n\
               fn a() {}\n\
               // the coverage note into the markdown\n\
               fn b() {}\n\
               // fixes bug where cache_name wasnt unique\n\
               fn c() {}\n\
               // TODO(alice): wire this up\n\
               fn d() {}\n\
               // FIXME: broken\n\
               fn e() {}\n";
    let ex = extract(Language::Rust, src).unwrap();
    let texts: Vec<&str> = ex.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts.len(), 2, "got {texts:?}");
    assert!(texts[0].contains("TODO(alice)"));
    assert!(texts[1].contains("FIXME"));
}

#[test]
fn note_marker_must_follow_whitespace() {
    // a marker quoted or bracketed is prose about markers, not an
    // annotation; one opening its comment or following a space is real.
    let src = "// a free-form marker (TODO/FIXME/NOTE/...)\n\
               fn a() {}\n\
               // \"NOTE\" must not trigger\n\
               fn b() {}\n\
               /* SAFETY: the pointer is non-null */\n\
               fn c() {}\n\
               // trailing HACK: still counts\n\
               fn d() {}\n";
    let ex = extract(Language::Rust, src).unwrap();
    let texts: Vec<&str> = ex.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts.len(), 2, "got {texts:?}");
    assert!(texts[0].contains("SAFETY"));
    assert!(texts[1].contains("HACK"));
}
