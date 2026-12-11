// `ccc changes --html --session`: the branch told as stories, read off real git history
use super::*;
use crate::changes::story::{brief, parse_patch, peek, Card, FilePatch, Line, Step, Story, MAX_PEEK};
use crate::prompts::{Beat, PromptRef, Turn, TurnEdit, Wrote};

// commit `base`, then `head` with `gone` taken out - committed, or left in the working tree - report on the two,
// let `adjust` add what the report would have read from transcripts, and tell the stories
fn told(
    base: &[(&str, &str)],
    head: &[(&str, &str)],
    gone: &[&str],
    worktree: bool,
    tag: &str,
    adjust: impl FnOnce(&mut ChangesReport),
) -> (ChangesReport, Stories) {
    let dir = std::env::temp_dir().join(format!("ccc-story-{tag}-{}", std::process::id()));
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
    if !worktree {
        commit_all(&dir, "branch work");
    }
    let opts = ChangesOptions { base: Some(base_sha), worktree, ..Default::default() };
    let mut report = changes(&dir, ".", &opts).unwrap_or_else(|e| panic!("{tag}: {e}"));
    adjust(&mut report);
    let s = story(&dir, &report, worktree).unwrap_or_else(|e| panic!("{tag}: {e}"));
    let _ = fs::remove_dir_all(&dir);
    (report, s)
}

fn kinds(story: &Story) -> Vec<String> {
    let cards = serde_json::to_value(&story.cards).unwrap();
    cards.as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap().to_string()).collect()
}

fn step(card: &Card) -> &Step {
    match card {
        Card::Change(s) => s,
        other => panic!("not a step: {other:?}"),
    }
}

fn files(card: &Card) -> Vec<&str> {
    step(card).files.iter().map(|f| f.path.as_str()).collect()
}

fn text(card: &Card) -> &str {
    match card {
        Card::Ask { text } | Card::Plan { text } | Card::Outcome { text } | Card::Note { text } => text,
        other => panic!("no text: {other:?}"),
    }
}

fn turn(id: &str, agent: &str, epoch: i64, prompt: &str, beats: Vec<Beat>, edits: &[&str]) -> Turn {
    Turn {
        id: id.into(),
        agent: agent.into(),
        session: "s".into(),
        model: Some("m".into()),
        ts: String::new(),
        branch: None,
        prompt: prompt.into(),
        edits: edits.iter().map(|p| TurnEdit { path: p.to_string(), tool: "Edit".into(), anchor: None, proposed: None }).collect(),
        changesets: Vec::new(),
        epoch,
        beats,
        resumes: false,
    }
}

// what an agent said, the calls it made next, and what they wrote and why
fn beat(text: &str, at: u64, calls: usize, wrote: &[(&str, Option<&str>)]) -> Beat {
    Beat {
        text: text.into(),
        at,
        calls: vec!["mcp__ccc__edit_text".into(); calls],
        changesets: Vec::new(),
        wrote: wrote.iter().map(|(p, w)| Wrote { path: p.to_string(), why: w.map(str::to_string) }).collect(),
    }
}

fn go(name: &str, n: u32) -> String {
    format!("package p\n\nfunc {name}() int {{\n\treturn {n}\n}}\n")
}

// With no request found, the branch is one story told file by file - each card a file's lines added and taken
// out, the definitions it touches and the first of its changed lines - then what to check before it merges.
#[test]
fn a_branch_no_request_explains_is_told_file_by_file() {
    let filler: String = (1..=8).map(|i| format!("// {i}\n")).collect();
    let inner: String = (1..=8).map(|i| format!("\t// s{i}\n")).collect();
    let charge = |a: u32, x: u32, y: u32| {
        format!(
            "package billing\n\nfunc Charge(c int) int {{\n\treturn c + {a}\n}}\n\n{filler}\n\
             func Settle(c int) int {{\n\tx := c + {x}\n{inner}\treturn x * {y}\n}}\n"
        )
    };
    let (charge_base, charge_head) = (charge(1, 1, 2), charge(2, 3, 4));
    let (report, s) = told(
        &[
            ("charge.go", &charge_base),
            ("refund.go", "package billing\n\nfunc Refund(c int) int {\n\treturn c - 1\n}\n"),
            ("README.md", "hello\n"),
            ("data.bin", "a\0b"),
        ],
        &[
            ("charge.go", &charge_head),
            ("audit.go", "package billing\n\nfunc Audit(c int) int {\n\treturn c * 3\n}\n"),
            ("README.md", "hello\nworld\n"),
            ("data.bin", "a\0c"),
        ],
        &["refund.go"],
        false,
        "by-file",
        |_| {},
    );
    assert_eq!((s.schema, s.changed_files), ("ccc-story/1", report.changed_files.len()));
    let kinds_of: Vec<&str> = s.stories.iter().map(|st| st.kind).collect();
    assert_eq!(kinds_of, ["unasked", "check"]);
    let change = &s.stories[0];
    assert_eq!((change.title.as_str(), change.agent.as_deref()), ("The change", None));
    assert!(text(&change.cards[0]).contains("No request"), "{:?}", change.cards[0]);
    let order: Vec<&str> = report.changed_files.iter().map(|f| f.path.as_str()).collect();
    let cards: Vec<&str> = change.cards[1..].iter().flat_map(files).collect();
    assert_eq!(cards, order, "a card for each file, in the report's order");
    let file = |path: &str| {
        change.cards[1..].iter().flat_map(|c| &step(c).files).find(|f| f.path == path).unwrap_or_else(|| panic!("no `{path}`"))
    };
    let names = |path: &str| file(path).names.iter().map(|n| (n.name.clone(), n.removed)).collect::<Vec<_>>();

    let charge = file("charge.go");
    assert_eq!((charge.status.as_str(), charge.plus, charge.minus), ("modified", 3, 3));
    assert_eq!(names("charge.go"), [("Charge".to_string(), false), ("Settle".to_string(), false)]);
    assert!(charge.names[0].coverage.is_some(), "a changed function carries its coverage");
    assert_eq!(charge.peek.iter().filter(|l| l.k == '~').count(), 2, "three hunks, a gap between each: {:#?}", charge.peek);
    assert!(charge.peek.contains(&Line { k: '-', o: Some(17), n: None, t: "\tx := c + 1".into() }));
    assert!(charge.peek.contains(&Line { k: '+', o: None, n: Some(17), t: "\tx := c + 3".into() }));

    let audit = file("audit.go");
    assert_eq!((audit.status.as_str(), audit.plus, audit.minus), ("added", 5, 0));
    assert_eq!(names("audit.go"), [("Audit".to_string(), false)]);
    let refund = file("refund.go");
    assert_eq!((refund.status.as_str(), refund.plus, refund.minus), ("deleted", 0, 5));
    assert_eq!(names("refund.go"), [("Refund".to_string(), true)]);
    let readme = file("README.md");
    assert_eq!((readme.plus, readme.minus, readme.names.len()), (1, 0, 0));
    assert!(readme.peek.contains(&Line { k: '+', o: None, n: Some(2), t: "world".into() }));
    let data = file("data.bin");
    assert!(data.binary && data.peek.is_empty(), "{data:?}");

    let Card::Check(check) = &s.stories[1].cards[0] else { panic!("the last story is not the check") };
    assert_eq!(s.stories[1].title, "Before you merge");
    assert!(check.tests.is_empty(), "no test reaches this change");
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["stories"][0]["cards"][1]["kind"], "change");
    assert_eq!(json["stories"][0]["cards"][1]["files"][0]["path"], order[0]);
}

// A card holding more files than it has lines for gives each its share: a long first file leaves the last its lines
#[test]
fn a_cards_lines_are_shared_between_its_files() {
    let long: String = (1..=40).map(|i| format!("line {i}\n")).collect();
    let paths: Vec<String> = (0..10).map(|i| format!("f{i}.txt")).collect();
    let base: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "one\n")).collect();
    let head: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), if p == "f7.txt" { long.as_str() } else { "two\n" })).collect();
    let (report, s) = told(&base, &head, &[], false, "shared-lines", |_| {});
    let order: Vec<&str> = report.changed_files.iter().map(|f| f.path.as_str()).collect();
    let last = step(s.stories[0].cards.last().unwrap());
    let shared: Vec<&str> = last.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(shared, order[7..], "past the cap, the files share the last card");
    assert_eq!(shared[0], "f7.txt");
    assert!(last.files.iter().all(|f| !f.peek.is_empty()), "every file shows its lines: {:#?}", last.files);
    assert!(last.files.iter().map(|f| f.peek.len()).sum::<usize>() <= MAX_PEEK);
}

// A hunk the room runs out in shows as far as its first change, or not at all - never its context alone
#[test]
fn a_peek_cut_short_ends_on_a_change() {
    let diff = ["diff --git a/a.rs b/a.rs", "--- a/a.rs", "+++ b/a.rs", "@@ -1,3 +1,3 @@", " a", "-b", "+B", " c", "@@ -10,5 +10,5 @@", " h", " i", "-j", "+J", " k"]
        .join("\n")
        + "\n";
    let patches = parse_patch(&diff);
    let kinds = |room| peek(patches.first(), room).iter().map(|l| l.k).collect::<String>();
    assert_eq!(kinds(6), " -+ ", "no room to reach the second hunk's change: the first alone");
    assert_eq!(kinds(8), " -+ ~  -", "room to reach it: as far as its change");
    assert_eq!(kinds(24), " -+ ~  -+ ");
}

// A file git has not seen is in no diff git prints: with the working tree asked for, its card shows it whole
#[test]
fn an_untracked_file_is_told_whole_when_the_worktree_is_asked_for() {
    let (_, s) = told(&[("README.md", "hello\n")], &[("notes.txt", "one\ntwo\n")], &[], true, "worktree", |_| {});
    assert!(s.worktree);
    let notes = &step(&s.stories[0].cards[1]).files[0];
    assert_eq!((notes.path.as_str(), notes.plus, notes.minus), ("notes.txt", 2, 0));
    assert_eq!(
        notes.peek,
        vec![Line { k: '+', o: None, n: Some(1), t: "one".into() }, Line { k: '+', o: None, n: Some(2), t: "two".into() }]
    );
}

// Each request is a story of its own, oldest first: what was asked, the plan the agent gave, a card for each step
// whose writes the branch still holds - why, in the reasons its edits gave, and what it said - and its last word.
// A step with nothing the branch holds is no card, a write outside the change is no file, a file the report
// credits to the request though no step was seen writing it is a step of its own, and an agent that tells no
// steps has the files it edited stand for one. What no request explains is told after.
#[test]
fn each_request_is_a_story_its_steps_told_by_why() {
    let (a1, b1, c1, a2, b3, c4) = (go("A", 1), go("B", 1), go("C", 1), go("A", 2), go("B", 3), go("C", 4));
    let base = [("a.go", a1.as_str()), ("b.go", b1.as_str()), ("c.go", c1.as_str()), ("d.md", "one\n")];
    let head = [("a.go", a2.as_str()), ("b.go", b3.as_str()), ("c.go", c4.as_str()), ("d.md", "two\n"), ("e.txt", "new\n")];
    let (_, s) = told(&base, &head, &[], false, "asks", |r| {
        let claude = turn(
            "claude:s:2",
            "claude",
            200,
            "  Make A and B add more\nplease",
            vec![
                beat("I'll raise A, then B.", 200_100, 2, &[("a.go", Some("make A add two"))]),
                beat("Now B.", 200_200, 1, &[("b.go", Some("make B add three")), ("outside.go", Some("not in the change"))]),
                beat("Checking the build.", 200_300, 1, &[]),
                beat("Done: A and B add more.", 200_400, 0, &[]),
            ],
            &[],
        );
        let copilot = turn("copilot:s:1", "copilot", 100, "Raise C", Vec::new(), &["c.go", "nowhere.go"]);
        r.turns = vec![claude, copilot];
        let d = r.changed_files.iter_mut().find(|f| f.path == "d.md").unwrap();
        d.prompted_by.push(PromptRef {
            turn: "claude:s:2".into(),
            agent: "claude".into(),
            ts: String::new(),
            prompt: String::new(),
            evidence: "temporal".into(),
            lines: None,
            proposed: None,
            agreed: None,
        });
    });
    let kinds_of: Vec<&str> = s.stories.iter().map(|st| st.kind).collect();
    assert_eq!(kinds_of, ["ask", "ask", "unasked", "check"]);

    let copilot = &s.stories[0];
    assert_eq!((copilot.title.as_str(), copilot.agent.as_deref(), copilot.at), ("Raise C", Some("copilot"), Some(100_000)));
    assert_eq!(kinds(copilot), ["ask", "change"]);
    assert_eq!(files(&copilot.cards[1]), ["c.go"], "the files it edited, those the branch holds");
    assert_eq!(step(&copilot.cards[1]).files[0].names[0].name, "C");

    let claude = &s.stories[1];
    assert_eq!(claude.title, "Make A and B add more");
    assert_eq!(text(&claude.cards[0]), "Make A and B add more\nplease");
    assert_eq!(kinds(claude), ["ask", "plan", "change", "change", "change", "outcome"]);
    assert_eq!(text(&claude.cards[1]), "I'll raise A, then B.");
    let (a, b, d) = (step(&claude.cards[2]), step(&claude.cards[3]), step(&claude.cards[4]));
    assert_eq!((files(&claude.cards[2]), a.whys.as_slice(), a.said.as_deref(), a.at), (vec!["a.go"], &["make A add two".to_string()][..], None, Some(200_100)));
    assert_eq!((files(&claude.cards[3]), b.whys.as_slice(), b.said.as_deref()), (vec!["b.go"], &["make B add three".to_string()][..], Some("Now B.")));
    assert_eq!((files(&claude.cards[4]), d.whys.len()), (vec!["d.md"], 0), "credited by the report, seen written by no step");
    assert_eq!(text(&claude.cards[5]), "Done: A and B add more.");

    let rest = &s.stories[2];
    assert_eq!((rest.title.as_str(), kinds(rest)), ("No request", vec!["note".to_string(), "change".to_string()]));
    assert_eq!(files(&rest.cards[1]), ["e.txt"]);
}

// What the agent did after the harness spoke - a compacted conversation's summary, a background task's report - is
// told in the story of the request it carried on, the latest of its session: its steps after that request's, its
// last word the story's. With no request of its session to carry on, it is a story of its own, said to carry on.
#[test]
fn the_harness_carrying_on_is_told_in_the_request_it_carries_on() {
    let (a1, b1, c1, a2, b2, c2) = (go("A", 1), go("B", 1), go("C", 1), go("A", 2), go("B", 2), go("C", 2));
    let base = [("a.go", a1.as_str()), ("b.go", b1.as_str()), ("c.go", c1.as_str())];
    let head = [("a.go", a2.as_str()), ("b.go", b2.as_str()), ("c.go", c2.as_str())];
    let (_, s) = told(&base, &head, &[], false, "carried", |r| {
        let asked = turn(
            "claude:s:1",
            "claude",
            100,
            "Raise A and B",
            vec![beat("Raising A.", 100_100, 1, &[("a.go", Some("raise A"))]), beat("A is raised.", 100_200, 0, &[])],
            &[],
        );
        let mut compacted = turn(
            "claude:s:2",
            "claude",
            200,
            "This session is being continued from a previous conversation.",
            vec![beat("Carrying on with B.", 200_100, 1, &[("b.go", Some("raise B"))]), beat("B is raised too.", 200_200, 0, &[])],
            &[],
        );
        compacted.resumes = true;
        let mut reported = turn(
            "claude:t:1",
            "claude",
            300,
            "<task-notification>build passed</task-notification>",
            vec![beat("The build passed, so C next.", 300_100, 1, &[("c.go", Some("raise C"))])],
            &[],
        );
        reported.resumes = true;
        reported.session = "t".into();
        r.turns = vec![asked, compacted, reported];
    });
    let kinds_of: Vec<&str> = s.stories.iter().map(|st| st.kind).collect();
    assert_eq!(kinds_of, ["ask", "ask", "check"]);

    let asked = &s.stories[0];
    assert_eq!((asked.title.as_str(), kinds(asked)), ("Raise A and B", vec!["ask", "plan", "change", "change", "outcome"].into_iter().map(String::from).collect()));
    assert_eq!((files(&asked.cards[2]), files(&asked.cards[3])), (vec!["a.go"], vec!["b.go"]));
    assert_eq!(step(&asked.cards[3]).said.as_deref(), Some("Carrying on with B."), "a carried-on turn's first words are a step's, not a plan");
    assert_eq!(text(&asked.cards[4]), "B is raised too.", "the last word is the last turn's");

    let carried = &s.stories[1];
    assert_eq!((carried.title.as_str(), kinds(carried)), ("Carried on", vec!["note".to_string(), "change".to_string()]));
    assert_eq!(files(&carried.cards[1]), ["c.go"]);
    assert_eq!(step(&carried.cards[1]).said.as_deref(), Some("The build passed, so C next."));
}

// A request of many steps keeps a length a person will watch: neighbouring steps share a card, in order, and a
// card names the first of its reasons and counts the rest
#[test]
fn a_long_request_shares_its_cards_in_order() {
    let beats: Vec<Beat> = (0..30).map(|i| beat(&format!("step {i}"), 1000 + i, 1, &[("a.go", Some(format!("why {i}").as_str()))])).collect();
    let (_, s) = told(&[("a.go", go("A", 1).as_str())], &[("a.go", go("A", 2).as_str())], &[], false, "long", |r| {
        r.turns = vec![turn("claude:s:1", "claude", 1, "Do it in thirty steps", beats, &[])];
    });
    let steps: Vec<&Step> = s.stories[0].cards.iter().filter(|c| matches!(c, Card::Change(_))).map(step).collect();
    assert_eq!(steps.len(), 8, "thirty steps on eight cards");
    assert_eq!(steps.iter().map(|st| st.whys.len() + st.more_whys).sum::<usize>(), 30, "every reason told or counted");
    assert_eq!(steps[0].whys, ["why 0", "why 1", "why 2"]);
    assert_eq!((steps[0].more_whys, steps[7].whys.as_slice()), (1, &["why 28".to_string(), "why 29".to_string()][..]));
    assert_eq!(steps[1].said.as_deref(), Some("step 4"), "a shared card speaks in its first step's words");
}

#[test]
fn a_long_text_is_cut_at_a_sentence_or_a_word() {
    assert_eq!(brief("  short  ", 10), "short");
    assert_eq!(brief("One two. Three four five six", 12), "One two.");
    assert_eq!(brief("alpha beta gamma delta", 13), "alpha beta…");
    assert_eq!(brief("alpha, beta gamma", 8), "alpha…");
}

// A patch read file by file: a rename (whose name has a space, so git ends its `---` line with a tab), a
// binary file, and a deleted one. An added `++x` prints as `+++x` and is a line, not a header, since the hunk
// still has lines to come.
#[test]
fn a_patch_is_read_by_its_hunks_own_counts() {
    let patch = "diff --git a/old name.rs b/new.rs\n\
                 similarity index 90%\n\
                 rename from old name.rs\n\
                 rename to new.rs\n\
                 index 1111111..2222222 100644\n\
                 --- a/old name.rs\t\n\
                 +++ b/new.rs\n\
                 @@ -1,3 +1,3 @@ fn a()\n \
                 a\n\
                 -b\n\
                 +++x\n \
                 c\n\
                 diff --git a/img.png b/img.png\n\
                 index 1111111..2222222 100644\n\
                 Binary files a/img.png and b/img.png differ\n\
                 diff --git a/gone.rs b/gone.rs\n\
                 deleted file mode 100644\n\
                 --- a/gone.rs\n\
                 +++ /dev/null\n\
                 @@ -1,2 +0,0 @@\n\
                 -x\n\
                 -y\n\
                 \\ No newline at end of file\n";
    let line = |k: char, o: Option<usize>, n: Option<usize>, t: &str| Line { k, o, n, t: t.into() };
    assert_eq!(
        parse_patch(patch),
        vec![
            FilePatch {
                path: "new.rs".into(),
                old: Some("old name.rs".into()),
                binary: false,
                hunks: vec![vec![
                    line(' ', Some(1), Some(1), "a"),
                    line('-', Some(2), None, "b"),
                    line('+', None, Some(2), "++x"),
                    line(' ', Some(3), Some(3), "c"),
                ]],
            },
            FilePatch { path: "img.png".into(), old: None, binary: true, hunks: vec![] },
            FilePatch {
                path: "gone.rs".into(),
                old: Some("gone.rs".into()),
                binary: false,
                hunks: vec![vec![line('-', Some(1), None, "x"), line('-', Some(2), None, "y")]],
            },
        ]
    );
}
