// What a diff takes out, and what it changes outside function bodies, read off real git history
use super::*;

// commit `base`, then a second commit that writes `head` and deletes `gone`, and diff the two
fn removal_fixture(base: &[(&str, &str)], head: &[(&str, &str)], gone: &[&str], tag: &str) -> ChangesReport {
    let dir = std::env::temp_dir().join(format!("ccc-removals-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    write_files(&dir, base);
    run(&dir, &["git", "init", "-q"]);
    commit_all(&dir, "base");
    let base_sha = rev_head(&dir);
    write_files(&dir, head);
    for path in gone {
        fs::remove_file(dir.join(path)).unwrap();
    }
    commit_all(&dir, "branch work");
    let opts = ChangesOptions { base: Some(base_sha), ..Default::default() };
    let report = changes(&dir, ".", &opts).unwrap_or_else(|e| panic!("{tag}: {e}"));
    let _ = fs::remove_dir_all(&dir);
    report
}

fn changed(report: &ChangesReport) -> Vec<(&str, &str)> {
    report.changed_functions.iter().map(|f| (f.file.as_str(), f.function.as_str())).collect()
}

// Deleting a function leaves a gap after the one above it: that one did not change. The deletion is
// reported for what it was, and so are a changed struct, a changed constant and a removed import.
#[test]
fn a_deleted_function_is_reported_and_its_neighbour_is_not() {
    let report = removal_fixture(
        &[(
            "billing.go",
            "package billing\n\
             \n\
             import \"fmt\"\n\
             \n\
             func Charge(c int) int { return c + 1 }\n\
             func Refund(c int) int { return c - 1 }\n\
             \n\
             type Ledger struct {\n\
             \tn int\n\
             }\n\
             \n\
             const Limit = 10\n",
        )],
        &[(
            "billing.go",
            "package billing\n\
             \n\
             func Charge(c int) int { return c + 1 }\n\
             \n\
             type Ledger struct {\n\
             \tn int\n\
             \tm int\n\
             }\n\
             \n\
             const Limit = 20\n",
        )],
        &[],
        "go",
    );
    assert!(changed(&report).is_empty(), "nothing still standing changed: {:?}", changed(&report));
    let deleted: Vec<(&str, &str, [usize; 2])> = report
        .deleted_functions
        .iter()
        .map(|d| (d.file.as_str(), d.function.as_str(), d.lines))
        .collect();
    assert_eq!(deleted, vec![("billing.go", "Refund", [6, 6])]);
    let defs: Vec<(&str, &str, [usize; 2], bool)> = report
        .changed_definitions
        .iter()
        .map(|d| (d.name.as_str(), d.kind.as_str(), d.lines, d.removed))
        .collect();
    assert_eq!(defs, vec![("Ledger", "struct", [5, 8], false), ("Limit", "const", [10, 10], false)]);
    let module: Vec<([usize; 2], bool)> = report.module_code.iter().map(|m| (m.lines, m.removed)).collect();
    assert_eq!(module, vec![([3, 3], true)], "the import, by its base line, and no blank line");
    assert_eq!(
        (report.counts.deleted_functions, report.counts.changed_definitions, report.counts.module_code),
        (1, 2, 1)
    );
}

// A decorator is part of the function it sits on: adding one changes that function, and so does taking one
// away - which leaves only a gap above the function on the head side.
#[test]
fn decorators_added_or_taken_away_change_their_function() {
    let report = removal_fixture(
        &[(
            "svc.py",
            "import os\n\
             \n\
             \n\
             def keep():\n\
             \x20   return 1\n\
             \n\
             \n\
             @cache\n\
             def fee(n):\n\
             \x20   return n\n\
             \n\
             \n\
             def other():\n\
             \x20   return 2\n",
        )],
        &[(
            "svc.py",
            "import os, sys\n\
             \n\
             \n\
             @trace\n\
             def keep():\n\
             \x20   return 1\n\
             \n\
             \n\
             def fee(n):\n\
             \x20   return n\n\
             \n\
             \n\
             def other():\n\
             \x20   return 2\n",
        )],
        &[],
        "py",
    );
    assert_eq!(changed(&report), vec![("svc.py", "keep"), ("svc.py", "fee")]);
    let keep = &report.changed_functions[0];
    assert_eq!(keep.lines, [5, 6], "changed through its decorator, still anchored at its definition");
    assert!(report.deleted_functions.is_empty());
    let module: Vec<([usize; 2], bool)> = report.module_code.iter().map(|m| (m.lines, m.removed)).collect();
    assert_eq!(module, vec![([1, 1], false)]);
}

// A file that is gone took every function in it, tests included
#[test]
fn a_deleted_file_reports_every_function_it_held() {
    let report = removal_fixture(
        &[
            ("src/lib.rs", "pub fn kept() -> u8 { 0 }\n"),
            (
                "src/old.rs",
                "pub fn gone() -> u8 { 1 }\n\
                 \n\
                 #[test]\n\
                 fn gone_works() { assert_eq!(gone(), 1); }\n",
            ),
        ],
        &[],
        &["src/old.rs"],
        "rs",
    );
    let deleted: Vec<(&str, [usize; 2], bool)> =
        report.deleted_functions.iter().map(|d| (d.function.as_str(), d.lines, d.test)).collect();
    assert_eq!(deleted, vec![("gone", [1, 1], false), ("gone_works", [3, 4], true)]);
    assert!(report.changed_functions.is_empty());
}
