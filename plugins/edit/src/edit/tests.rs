use super::diff::counts;
use super::lines::removal;
use super::names::{substitute, valid_ident};
use super::*;
use std::fs;
use std::path::PathBuf;

// a throwaway directory removed on drop
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("ccc-edit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_path_stays_inside_the_root() {
    let d = Dir::new("confine");
    let root = &d.0;
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();
    assert_eq!(confine(root, "src/a.rs").unwrap().0, "src/a.rs");
    assert_eq!(confine(root, "./src/../src/a.rs").map(|c| c.0).ok(), None, "`..` is refused even when it lands inside");
    assert_eq!(confine(root, &root.join("src/a.rs").to_string_lossy()).unwrap().0, "src/a.rs");
    assert!(confine(root, "/etc/passwd").is_err());
    assert!(confine(root, "../outside.rs").is_err());
    assert!(confine(root, ".git/config").is_err());
    assert!(confine(root, "src").is_err(), "a directory is not a file");
    assert!(confine(root, ".ccc/edits.jsonl").is_err(), "the ledgers are not hand-edited");
    assert!(confine(root, ".ccc/map.json").is_ok());
    assert!(confine(root, "").is_err());
}

#[cfg(unix)]
#[test]
fn a_symlink_on_the_way_is_refused() {
    let d = Dir::new("symlink");
    let outside = Dir::new("symlink-target");
    std::os::unix::fs::symlink(&outside.0, d.0.join("escape")).unwrap();
    fs::write(outside.0.join("f.rs"), "fn f() {}\n").unwrap();
    std::os::unix::fs::symlink(outside.0.join("f.rs"), d.0.join("link.rs")).unwrap();
    let e = confine(&d.0, "escape/f.rs").unwrap_err();
    assert!(e.contains("symlink"), "{e}");
    assert!(confine(&d.0, "link.rs").unwrap_err().contains("symlink"));
    assert!(confine(&d.0, "escape/new.rs").is_err(), "nor a new file beyond one");
}

#[test]
fn a_find_substring_keeps_each_identifiers_case_shape() {
    assert_eq!(substitute("hello_all", "hello", "hi"), "hi_all");
    assert_eq!(substitute("HelloWorld", "hello", "hi"), "HiWorld");
    assert_eq!(substitute("MAX_HELLO", "hello", "hi"), "MAX_HI");
    assert_eq!(substitute("say_hello_hello", "hello", "hi"), "say_hi_hi");
    assert!(valid_ident("hi_all") && valid_ident("_x") && valid_ident("$el"));
    assert!(!valid_ident("1x") && !valid_ident("a-b") && !valid_ident(""));
}

#[test]
fn the_diff_shows_only_what_moved() {
    let before = "a\nb\nc\nd\ne\nf\ng\n";
    let after = "a\nb\nC\nd\ne\nf\ng\nh\n";
    let d = unified("x.rs", Some(before), Some(after)).join("\n");
    assert!(d.contains("@@ -2,3 +2,3 @@\n b\n-c\n+C\n d"), "{d}");
    assert!(d.contains("+h"), "{d}");
    assert!(!d.contains(" a\n"), "context is one line, not the file: {d}");
    assert_eq!(counts(Some(before), Some(after)), (2, 1));
    let new = unified("n.rs", None, Some("x\n")).join("\n");
    assert!(new.starts_with("--- /dev/null\n+++ b/n.rs\n@@ -0,0 +1,1 @@\n+x"), "{new}");
}

#[test]
fn a_hunk_names_both_sides_even_when_one_is_empty() {
    let before = "a\nb\nc\nd\ne\n";
    let after = "a\nB\nc\nx\ny\nd\n";
    assert_eq!(
        hunks(Some(before), Some(after)),
        vec![
            // b -> B
            Hunk { before: (2, 1), after: (2, 1) },
            // x, y land before d
            Hunk { before: (4, 0), after: (4, 2) },
            // e goes, and the end of `after` is where it went
            Hunk { before: (5, 1), after: (7, 0) },
        ]
    );
    assert_eq!(Hunk::span((4, 0)), (4, 4));
    assert_eq!(Hunk::span((4, 2)), (4, 5));
    assert_eq!(hunks(None, Some("x\n")), vec![Hunk { before: (1, 0), after: (1, 1) }]);
    assert!(hunks(Some(before), Some(before)).is_empty());
}

#[test]
fn a_step_carries_both_texts_and_a_revert_runs_backwards() {
    let file = |before: Option<&str>, after: Option<&str>| FileChange {
        before: before.map(str::to_string),
        after: after.map(str::to_string),
    };
    let cs = Changeset {
        id: "c1-x".into(),
        ops: vec!["text a.rs (1 replacement(s))".into()],
        files: BTreeMap::from([
            ("a.rs".to_string(), file(Some("fn a() {}\n"), Some("fn a() { b(); }\n"))),
            ("b.rs".to_string(), file(None, Some("fn b() {}\n"))),
            // staged and staged back - nothing moves, so the step leaves it out
            ("c.rs".to_string(), file(Some("x\n"), Some("x\n"))),
        ]),
        renames: BTreeMap::new(),
        moved: BTreeMap::new(),
        intents: Vec::new(),
        calls: Vec::new(),
    };
    let applied = cs.activity("applied");
    assert_eq!((applied.changeset.as_str(), applied.status), ("c1-x", "applied"));
    let paths: Vec<&str> = applied.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["a.rs", "b.rs"]);
    assert_eq!(applied.files[0].after.as_deref(), Some("fn a() { b(); }\n"));
    assert_eq!(applied.files[1].before, None);

    let reverted = cs.activity("reverted");
    assert_eq!(reverted.files[0].before.as_deref(), Some("fn a() { b(); }\n"));
    assert_eq!(reverted.files[0].after.as_deref(), Some("fn a() {}\n"));
    // reverting a created file removes it
    assert_eq!(reverted.files[1].after, None);
}

// A changeset staged over several calls is applied as those calls, in the
// order they came, and reverted as the same calls run backwards.
#[test]
fn a_changeset_replays_the_calls_that_built_it() {
    let dir = Dir::new("calls");
    fs::write(dir.0.join("a.rs"), "fn a() {}\n").unwrap();
    let caches = Vec::new();
    let ctx = Ctx { root: &dir.0, caches: &caches };
    let mut store = Store::new();
    let stage = |changeset: Option<&str>, intent: &str| Stage {
        changeset: changeset.map(str::to_string),
        intent: Some(intent.into()),
        ..Default::default()
    };
    let first = text(&ctx, &mut store, "a.rs", Some("fn a() {}"), Some("fn a() { b(); }"), false, false, &stage(None, "call b"))
        .unwrap();
    assert_eq!(first.activity.len(), 1);
    let id = first.activity[0].changeset.clone();
    let second = text(&ctx, &mut store, "a.rs", None, Some("fn a() { b(); }\n\nfn b() {}\n"), false, false, &stage(Some(&id), "add b"))
        .unwrap();
    // a staging call is its own change, not the changeset so far
    assert_eq!(second.activity[0].files[0].before.as_deref(), Some("fn a() { b(); }\n"));
    assert_eq!(second.activity[0].intent, ["add b"]);

    let applied = apply(&dir.0, &mut store, &id).unwrap().activity;
    let sides: Vec<(&str, Option<&str>, Option<&str>)> = applied
        .iter()
        .map(|s| (s.status, s.files[0].before.as_deref(), s.files[0].after.as_deref()))
        .collect();
    assert_eq!(
        sides,
        [
            ("applied", Some("fn a() {}\n"), Some("fn a() { b(); }\n")),
            ("applied", Some("fn a() { b(); }\n"), Some("fn a() { b(); }\n\nfn b() {}\n")),
        ]
    );
    let reverted = revert(&dir.0, &mut store, &id).unwrap().activity;
    let intents: Vec<&str> = reverted.iter().map(|s| s.intent[0].as_str()).collect();
    assert_eq!(intents, ["add b", "call b"]);
    assert_eq!(reverted[0].files[0].after.as_deref(), Some("fn a() { b(); }\n"));
    assert_eq!(reverted[1].files[0].after.as_deref(), Some("fn a() {}\n"));
}

// A directory moves as one change - told file by file as moves, written all
// at once, its emptied tree removed, and put back whole by a revert.
#[test]
fn a_directory_moves_whole_and_leaves_no_empty_directory_behind() {
    let dir = Dir::new("move");
    let root = &dir.0;
    fs::create_dir_all(root.join("old/deep")).unwrap();
    fs::write(root.join("old/a.rs"), "fn a() {}\n").unwrap();
    fs::write(root.join("old/deep/b.md"), "# b\n").unwrap();
    fs::write(root.join("old/.hidden"), "h\n").unwrap();
    let caches = Vec::new();
    let ctx = Ctx { root, caches: &caches };
    let mut store = Store::new();
    let stage = Stage { intent: Some("rename the project".into()), ..Default::default() };
    let staged = move_path(&ctx, &mut store, "old", "new", &stage).unwrap();
    // each file is one line, not its text removed and written again
    assert!(staged.text.contains("rename old/a.rs -> new/a.rs"), "{}", staged.text);
    assert!(!staged.text.contains("+fn a() {}"), "{}", staged.text);
    let id = staged.activity[0].changeset.clone();

    let done = apply(root, &mut store, &id).unwrap();
    assert!(done.text.contains("3 file(s) written"), "{}", done.text);
    assert!(done.text.contains("new/deep/b.md (moved from old/deep/b.md)"), "{}", done.text);
    assert_eq!(fs::read_to_string(root.join("new/deep/b.md")).unwrap(), "# b\n");
    assert_eq!(fs::read_to_string(root.join("new/.hidden")).unwrap(), "h\n");
    assert!(!root.join("old").exists(), "the emptied tree goes with its files");
    // the ledger keeps the move, not the moved text as new writing
    let ledger = fs::read_to_string(root.join(".ccc").join(LEDGER_NAME)).unwrap();
    assert!(ledger.contains(r#""from":"old/a.rs""#), "{ledger}");
    assert!(!ledger.contains("fn a() {}"), "{ledger}");

    revert(root, &mut store, &id).unwrap();
    assert_eq!(fs::read_to_string(root.join("old/deep/b.md")).unwrap(), "# b\n");
    assert!(!root.join("new").exists());
}

#[test]
fn a_move_refuses_a_taken_path_itself_and_a_file_that_is_not_text() {
    let dir = Dir::new("move-refuse");
    let root = &dir.0;
    fs::create_dir_all(root.join("a")).unwrap();
    fs::write(root.join("a/x.txt"), "x\n").unwrap();
    fs::write(root.join("a/logo.png"), [0x89u8, 0x50, 0xff, 0xfe]).unwrap();
    fs::write(root.join("b.txt"), "b\n").unwrap();
    let caches = Vec::new();
    let ctx = Ctx { root, caches: &caches };
    let mut store = Store::new();
    let stage = Stage { intent: Some("tidy".into()), ..Default::default() };
    let mut try_move = |from: &str, to: &str| move_path(&ctx, &mut store, from, to, &stage).map(|o| o.text);
    assert!(try_move("a", "a/inner").unwrap_err().contains("into itself"));
    assert!(try_move("a/x.txt", "b.txt").unwrap_err().contains("already exists"));
    assert!(try_move("missing", "c").unwrap_err().contains("does not exist"));
    assert!(try_move("a", "c").unwrap_err().contains("not text"), "one file that is not text stops the whole move");
    assert!(try_move("b.txt", "../out.txt").is_err());
    assert!(try_move("b.txt", ".git/b.txt").is_err());
    // an empty directory may stand where a directory lands
    fs::remove_file(root.join("a/logo.png")).unwrap();
    fs::create_dir_all(root.join("c")).unwrap();
    assert!(try_move("a", "c").unwrap().contains("rename a/x.txt -> c/x.txt"));
    assert!(root.join("a/x.txt").exists(), "staged, nothing written yet");
}

#[test]
fn removing_the_last_file_of_a_directory_removes_the_directory() {
    let dir = Dir::new("prune");
    let root = &dir.0;
    fs::create_dir_all(root.join("docs/old")).unwrap();
    fs::write(root.join("docs/old/a.md"), "a\n").unwrap();
    fs::write(root.join("docs/keep.md"), "k\n").unwrap();
    let caches = Vec::new();
    let ctx = Ctx { root, caches: &caches };
    let mut store = Store::new();
    let stage = Stage { intent: Some("drop the old page".into()), apply: true, ..Default::default() };
    text(&ctx, &mut store, "docs/old/a.md", None, None, false, true, &stage).unwrap();
    assert!(!root.join("docs/old").exists());
    assert!(root.join("docs/keep.md").exists(), "a directory that still holds a file stays");
}

#[test]
fn an_answer_names_the_changesets_it_applied() {
    let text = format!("# edit_apply - {APPLIED_PHRASE}`c4-k2x9`\nnext");
    assert_eq!(applied_ids(&text), vec!["c4-k2x9"]);
    assert!(applied_ids("staged, nothing written yet").is_empty());
}

#[test]
fn a_removed_definition_takes_its_lines_and_closes_the_gap() {
    let src = "fn a() {}\n\nfn b() {}\n\nfn c() {}\n";
    let start = src.find("fn b").unwrap();
    let (s, e) = removal(src, start, start + "fn b() {}".len());
    let mut out = src.to_string();
    out.replace_range(s..e, "");
    assert_eq!(out, "fn a() {}\n\nfn c() {}\n");
    // inline, the node and its separator go and the rest of the line stays
    let src = "enum M { Fast, Slow }";
    let start = src.find("Fast").unwrap();
    let (s, e) = removal(src, start, start + 4);
    let mut out = src.to_string();
    out.replace_range(s..e, "");
    assert_eq!(out, "enum M { Slow }");
}
