// What `.ccc/map.json` excludes is no change a report counts, though git tracks it and the branch changed it
use super::*;

#[test]
fn an_excluded_directory_changes_nothing_the_report_counts() {
    let report = changes_fixture(
        &[
            (".ccc/map.json", r#"{ "exclude": ["scripts"] }"#),
            ("lib/pay.py", "def fee(x):\n    return x\n"),
            ("scripts/release.py", "def release():\n    return 1\n\n\ndef retired():\n    return 2\n"),
        ],
        &[
            ("lib/pay.py", "def fee(x):\n    return x + 1\n"),
            ("scripts/release.py", "def release():\n    return 3\n"),
        ],
        "exclude",
    );
    let files: Vec<&str> = report.changed_files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, vec!["lib/pay.py"]);
    let functions: Vec<(&str, &str)> =
        report.changed_functions.iter().map(|f| (f.file.as_str(), f.function.as_str())).collect();
    assert_eq!(functions, vec![("lib/pay.py", "fee")]);
    assert!(report.deleted_functions.is_empty(), "{:?}", report.deleted_functions);
}
