// The fewest tests that run every change a test is known to reach, read off real git history
use super::*;

const PAY: &str = "def fee(cents):\n    return 30\n\n\n\
def round_cents(cents):\n    return int(cents)\n\n\n\
def charge(cents):\n    return round_cents(cents) + fee(cents)\n\n\n\
def refund(cents):\n    return -cents\n\n\n\
def audit(cents):\n    return cents\n";

const PAY_HEAD: &str = "def fee(cents):\n    return 25\n\n\n\
def round_cents(cents):\n    return int(round(cents))\n\n\n\
def charge(cents):\n    return round_cents(cents) + fee(cents) + 1\n\n\n\
def refund(cents):\n    return 0 - cents\n\n\n\
def audit(cents):\n    return cents * 1\n";

const TESTS: &str = "from lib.pay import charge, fee, refund\n\n\n\
def test_fee():\n    assert fee(1) == 30\n\n\n\
def test_charge():\n    assert charge(1) == 31\n\n\n\
def test_refund():\n    assert refund(1) == -1\n";

// `test_charge` runs `fee` and `round_cents` through `charge`, so `test_fee` adds nothing; `test_refund` is the
// only test that runs `refund`; and `audit`, which no test reaches, is left out rather than guessed in
#[test]
fn the_fewest_tests_run_every_change_a_test_reaches() {
    let report = changes_fixture(&[("lib/pay.py", PAY), ("lib/test_pay.py", TESTS)], &[("lib/pay.py", PAY_HEAD)], "minimal");
    let audit = report.changed_functions.iter().find(|f| f.function == "audit").expect("audit changed");
    assert_eq!(audit.coverage, Coverage::Untested);

    let m = &report.minimal_tests;
    let picked: Vec<(&str, Vec<&str>)> = m
        .tests
        .iter()
        .map(|t| (t.test.as_str(), t.runs.iter().map(|f| f.function.as_str()).collect()))
        .collect();
    assert_eq!(
        picked,
        vec![("test_charge", vec!["fee", "round_cents", "charge"]), ("test_refund", vec!["refund"])],
        "the most changes first, each test's in report order"
    );
    assert!(m.exact, "two tests is proven the fewest");
    assert_eq!((m.functions, m.candidates), (4, 3), "four changes run, three tests tied to them");
    assert!(m.tests.iter().all(|t| t.file == "lib/test_pay.py" && t.owner.is_none()));
    // one command runs exactly the two, by their pytest node ids
    let run: Vec<&str> = m.commands.iter().filter_map(|c| c["command"].as_str()).collect();
    assert_eq!(run, vec!["pytest lib/test_pay.py::test_charge lib/test_pay.py::test_refund"]);
}

const FLOW: &str = "from lib.pay import charge, refund\n\n\n\
def test_checkout():\n    assert charge(1) + refund(1) == 30\n";

fn picked(report: &ChangesReport) -> Vec<(String, &'static str, &'static str, Option<u64>)> {
    report.minimal_tests.tests.iter().map(|t| (t.test.clone(), t.kind, t.kind_from, t.duration_ms)).collect()
}

// One integration test runs every change, and two unit tests run them between them: the two are the quicker,
// as their kinds say - until a recorded run times the integration test at a fraction of what they take.
#[test]
fn unit_tests_are_the_quickest_unless_a_recorded_run_says_otherwise() {
    let base = [("lib/pay.py", PAY), ("lib/test_pay.py", TESTS), ("lib/tests/integration/test_flow.py", FLOW)];
    let report = changes_fixture(&base, &[("lib/pay.py", PAY_HEAD)], "minimal-kinds");
    assert_eq!(
        picked(&report),
        vec![("test_charge".into(), "unit", "path", None), ("test_refund".into(), "unit", "path", None)],
        "two unit tests are quicker than one integration test"
    );
    let m = &report.minimal_tests;
    assert_eq!((m.functions, m.changed, m.candidates), (4, 5, 4), "four of five changes run, four tests tied");

    let rec = |name: &str, file: &str, kind: &str, ms: u64| {
        format!(r#"{{"schema":"ccc-observed/1","fixture":{{"name":"{name}","kind":"{kind}","file":"{file}","language":"python"}},"duration_ms":{ms},"files":[]}}"#)
    };
    let records = [
        rec("test_checkout", "lib/tests/integration/test_flow.py", "integration", 100),
        rec("test_charge", "lib/test_pay.py", "unit", 900),
        rec("test_refund", "lib/test_pay.py", "unit", 900),
    ]
    .join("\n");
    let timed: Vec<(&str, &str)> = base.iter().copied().chain([(".ccc/observed/run.jsonl", records.as_str())]).collect();
    let report = changes_fixture(&timed, &[("lib/pay.py", PAY_HEAD)], "minimal-recorded");
    assert_eq!(picked(&report), vec![("test_checkout".into(), "integration", "recorded", Some(100))]);
}
