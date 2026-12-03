use crate::git::{git, git_bytes, resolve_base};
use crate::paths::is_dotfile;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// parse `git diff --name-status -z` output into (status, path) pairs, leaving
// dotfiles out: no report names them.
pub fn parse_name_status(raw: &[u8]) -> Vec<(String, String)> {
    let mut out = name_status_pairs(raw);
    out.retain(|(_, path)| !is_dotfile(path));
    out
}

// Files git does not track yet, less the ones it ignores and the dotfiles.
// A brand new file is a change too, and `git diff` cannot see it.
pub fn untracked(root: &Path) -> Result<Vec<String>> {
    Ok(git_bytes(root, &["ls-files", "--others", "--exclude-standard", "-z"])?
        .split(|&b| b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .filter(|s| !s.is_empty() && !is_dotfile(s))
        .collect())
}

fn name_status_pairs(raw: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut it = raw
        .split(|&b| b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .filter(|s| !s.is_empty());
    while let Some(status) = it.next() {
        let kind = status.chars().next().unwrap_or('?');
        match kind {
            'R' | 'C' => {
                let (Some(old), Some(new)) = (it.next(), it.next()) else { break };
                out.push((status_label(kind).to_string(), new));
                if kind == 'R' {
                    out.push(("deleted".to_string(), old));
                }
            }
            _ => {
                let Some(path) = it.next() else { break };
                out.push((status_label(kind).to_string(), path));
            }
        }
    }
    out
}

fn status_label(kind: char) -> &'static str {
    match kind {
        'A' => "added",
        'M' => "modified",
        'D' => "deleted",
        'R' => "renamed",
        'C' => "copied",
        'T' => "type_changed",
        _ => "changed",
    }
}

// What every patch ccc reads asks of git, whatever the user's or the repository's config says: no external
// diff tool and no textconv filter standing in for the patch, no colour codes in it, the `a/` and `b/`
// prefixes the parsers strip (not `diff.noprefix`'s none or `diff.mnemonicPrefix`'s `c/` and `w/`), and hunks
// never merged across the unchanged lines between them (`diff.interHunkContext`), which would count those
// lines as changed.
pub const PATCH_ARGS: &[&str] = &[
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--inter-hunk-context=0",
];

// A path git prints as it is, not as `"caf\303\251.rs"` - a name it still has to quote (a quote, a tab or a
// newline in it) is unquoted by `unquote`
pub const RAW_PATHS: [&str; 2] = ["-c", "core.quotePath=false"];

// The `--unified=0` patch of `refs` (the base, then HEAD unless the working tree is meant), as `parse_hunks`
// and `parse_removals` read it
pub fn hunk_diff(root: &Path, refs: &[&str]) -> Result<String> {
    let mut args: Vec<&str> = RAW_PATHS.to_vec();
    args.extend(["diff", "--relative", "--unified=0", "-M"]);
    args.extend(PATCH_ARGS);
    args.extend(refs);
    git(root, &args)
}

// git's C-style quoting undone - `\"`, `\\`, `\t`, `\n` and their kin, and `\ooo` octal bytes - for a path
// it printed between double quotes. Anything else is left as it was.
pub fn unquote(path: &str) -> String {
    let Some(inner) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) else {
        return path.to_string();
    };
    let b = inner.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 == b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let simple = match b[i + 1] {
            b'a' => Some(0x07),
            b'b' => Some(0x08),
            b't' => Some(b'\t'),
            b'n' => Some(b'\n'),
            b'v' => Some(0x0b),
            b'f' => Some(0x0c),
            b'r' => Some(b'\r'),
            b'"' => Some(b'"'),
            b'\\' => Some(b'\\'),
            _ => None,
        };
        if let Some(v) = simple {
            out.push(v);
            i += 2;
            continue;
        }
        let octal = b
            .get(i + 1..i + 4)
            .filter(|d| d.iter().all(|x| (b'0'..=b'7').contains(x)))
            .map(|d| d.iter().fold(0u32, |n, x| n * 8 + u32::from(x - b'0')))
            .and_then(|n| u8::try_from(n).ok());
        match octal {
            Some(v) => {
                out.push(v);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// The path a `---`/`+++` header names, as the repository spells it: `/dev/null` is none, a quoted one is
// unquoted, the side's prefix comes off, and the tab git ends the line with when the name holds a space goes.
// A dotfile's lines are no report's business.
fn header_path(rest: &str, prefix: &str) -> Option<String> {
    let rest = rest.strip_suffix('\t').unwrap_or(rest).trim_end_matches('\r');
    if rest == "/dev/null" {
        return None;
    }
    let p = unquote(rest);
    let p = p.strip_prefix(prefix).map(str::to_string).unwrap_or(p);
    (!is_dotfile(&p)).then_some(p)
}

// Parse a `--unified=0` diff into per-file changed line ranges on the NEW side. A pure deletion
// (`+C,0`) removed the lines between C and C+1, so it becomes the empty range `(C+1, C)`: it touches
// a span holding both of those lines - a body lines were cut from - and not the function that merely
// ends at C, above the gap.
pub fn parse_hunks(diff: &str) -> BTreeMap<String, Vec<(usize, usize)>> {
    let mut out: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut current: Option<String> = None;
    // `---`/`+++` name a file only in a file's header: past its first `@@`, `+++ x` is an added `++ x`
    let mut in_header = false;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            in_header = true;
            continue;
        }
        if line.starts_with("@@") {
            in_header = false;
        }
        if let Some(rest) = line.strip_prefix("+++ ").filter(|_| in_header) {
            current = header_path(rest, "b/");
        } else if line.starts_with("@@") {
            let Some(file) = &current else { continue };
            // `@@ -A[,B] +C[,D] @@ ...` - take the +C[,D] token
            let Some(plus) = line.split_whitespace().find(|t| t.starts_with('+')) else {
                continue;
            };
            let mut nums = plus[1..].splitn(2, ',');
            let Some(start) = nums.next().and_then(|n| n.parse::<usize>().ok()) else {
                continue;
            };
            let count = nums
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(1);
            let range = if count == 0 {
                (start + 1, start) // the gap the deletion left, after line `start`
            } else {
                (start, start + count - 1)
            };
            out.entry(file.clone()).or_default().push(range);
        }
    }
    out
}

// What one file's diff took away: the base-side lines each hunk replaced or removed
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    // the path on the base side
    pub old: String,
    // the path on the head side; `None` when the file is gone
    pub new: Option<String>,
    // base-side line ranges, each with whether the head kept nothing in its place (a pure deletion)
    pub ranges: Vec<(usize, usize, bool)>,
}

// Parse a `--unified=0` diff into the base-side lines it replaces or removes, per file. Hunks that only
// add lines remove nothing and are left out, and so is any file that loses no line.
pub fn parse_removals(diff: &str) -> Vec<Removal> {
    let mut out: Vec<Removal> = Vec::new();
    let mut old: Option<String> = None;
    let side = header_path;
    // as in `parse_hunks`: past a file's first `@@`, `--- x` is a removed `-- x`
    let mut in_header = false;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            in_header = true;
            continue;
        }
        if line.starts_with("@@") {
            in_header = false;
        }
        if let Some(rest) = line.strip_prefix("--- ").filter(|_| in_header) {
            old = side(rest, "a/");
        } else if let Some(rest) = line.strip_prefix("+++ ").filter(|_| in_header) {
            let Some(from) = old.clone() else { continue };
            out.push(Removal { old: from, new: side(rest, "b/"), ranges: Vec::new() });
        } else if line.starts_with("@@") {
            let Some(current) = out.last_mut().filter(|r| old.as_deref() == Some(r.old.as_str())) else {
                continue;
            };
            // `@@ -A[,B] +C[,D] @@`
            let span = |sign: char| -> Option<(usize, usize)> {
                let tok = line.split_whitespace().find(|t| t.starts_with(sign))?;
                let mut nums = tok[1..].splitn(2, ',');
                let start = nums.next()?.parse::<usize>().ok()?;
                let count = nums.next().map_or(Some(1), |n| n.parse::<usize>().ok())?;
                Some((start, count))
            };
            let (Some((a, b)), Some((_, d))) = (span('-'), span('+')) else { continue };
            if b > 0 {
                current.ranges.push((a, a + b - 1, d == 0));
            }
        }
    }
    out.retain(|r| !r.ranges.is_empty());
    out
}

// The changed line ranges per file, plus when each of those files was last written. `prompts`
// needs both: the ranges say what moved, the times say which request was in flight when it moved.
pub fn changed_line_times(
    root: &Path,
    base: Option<&str>,
    worktree: bool,
) -> Result<(String, BTreeMap<String, Vec<(usize, usize)>>, BTreeMap<String, i64>)> {
    let (base_label, base_sha) = resolve_base(root, base)?;
    let mut diff_refs: Vec<&str> = vec![&base_sha];
    if !worktree {
        diff_refs.push("HEAD");
    }
    let mut hunks = parse_hunks(&hunk_diff(root, &diff_refs)?);
    let mut uncommitted = BTreeSet::new();
    if worktree {
        for path in untracked(root)? {
            hunks.entry(path.clone()).or_insert_with(|| vec![(1, usize::MAX)]);
            uncommitted.insert(path);
        }
        for (_, p) in parse_name_status(&git_bytes(
            root,
            &["diff", "--relative", "--name-status", "-z", "-M", "HEAD"],
        )?) {
            uncommitted.insert(p);
        }
    }
    let times = write_times(root, &base_sha, &hunks, &uncommitted);
    Ok((base_label, hunks, times))
}

// When each changed file was last written, in epoch seconds
pub fn write_times(
    root: &Path,
    base_sha: &str,
    hunks: &BTreeMap<String, Vec<(usize, usize)>>,
    uncommitted: &BTreeSet<String>,
) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    let range = format!("{base_sha}..HEAD");
    if let Ok(log) = git(
        root,
        &["-c", "core.quotePath=false", "log", "--format=@%ct", "--name-only", "--relative", &range],
    ) {
        // newest commit first, so the first mention of a path is its latest
        let mut stamp = 0i64;
        for line in log.lines() {
            match line.strip_prefix('@') {
                Some(t) => stamp = t.trim().parse().unwrap_or(0),
                None => {
                    let path = unquote(line);
                    if hunks.contains_key(&path) {
                        out.entry(path).or_insert(stamp);
                    }
                }
            }
        }
    }
    for path in uncommitted {
        let Ok(mtime) = fs::metadata(root.join(path))
            .and_then(|m| m.modified())
            .and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })
        else {
            continue;
        };
        out.insert(path.clone(), mtime.as_secs() as i64);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_parser_ranges_and_deletions() {
        let diff = "\
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,2 +12,3 @@ fn ctx()
 body
@@ -30 +40 @@
@@ -50,2 +60,0 @@
diff --git a/gone.rs b/gone.rs
--- a/gone.rs
+++ /dev/null
@@ -1,5 +0,0 @@
";
        let h = parse_hunks(diff);
        // the pure deletion after line 60 is the empty gap between 60 and 61, not line 60 itself
        assert_eq!(h["src/a.rs"], vec![(12, 14), (40, 40), (61, 60)]);
        // deleted files have no new side
        assert!(!h.contains_key("gone.rs"));

        // the base side: what each hunk replaced, and whether the head kept anything in its place
        assert_eq!(
            parse_removals(diff),
            vec![
                Removal {
                    old: "src/a.rs".into(),
                    new: Some("src/a.rs".into()),
                    ranges: vec![(10, 11, false), (30, 30, false), (50, 51, true)],
                },
                Removal { old: "gone.rs".into(), new: None, ranges: vec![(1, 5, true)] },
            ]
        );
    }

    // a file that only gains lines, or is new, removes nothing; a rename keeps both paths
    #[test]
    fn removals_skip_pure_additions_and_follow_renames() {
        let diff = "\
diff --git a/new.rs b/new.rs
--- /dev/null
+++ b/new.rs
@@ -0,0 +1,3 @@
diff --git a/grow.rs b/grow.rs
--- a/grow.rs
+++ b/grow.rs
@@ -4,0 +5,2 @@
diff --git a/old/m.rs b/new/m.rs
--- a/old/m.rs
+++ b/new/m.rs
@@ -7 +7,0 @@
";
        assert_eq!(
            parse_removals(diff),
            vec![Removal { old: "old/m.rs".into(), new: Some("new/m.rs".into()), ranges: vec![(7, 7, true)] }]
        );
    }

    // `--unified=0` still prints the changed lines: a removed `-- note` and an added `++ x` are content
    #[test]
    fn changed_lines_that_look_like_headers_are_content() {
        let diff = "\
diff --git a/q.sql b/q.sql
--- a/q.sql
+++ b/q.sql
@@ -3 +3 @@
--- old note
+++ new note
@@ -9,2 +9,0 @@
--- gone
-select 1;
";
        assert_eq!(parse_hunks(diff)["q.sql"], vec![(3, 3), (10, 9)]);
        assert_eq!(
            parse_removals(diff),
            vec![Removal { old: "q.sql".into(), new: Some("q.sql".into()), ranges: vec![(3, 3, false), (9, 10, true)] }]
        );
    }

    // git quotes a name holding a quote, a tab or a byte it will not print raw, and ends the header with a
    // tab when the name holds a space: the path comes back as the repository spells it
    #[test]
    fn quoted_and_spaced_header_paths_read_as_the_repository_spells_them() {
        let diff = "diff --git \"a/src/caf\\303\\251.rs\" \"b/src/caf\\303\\251.rs\"\n\
                    --- \"a/src/caf\\303\\251.rs\"\n\
                    +++ \"b/src/caf\\303\\251.rs\"\n\
                    @@ -2 +2 @@\n\
                    diff --git a/my notes.rs b/my notes.rs\n\
                    --- a/my notes.rs\t\n\
                    +++ b/my notes.rs\t\n\
                    @@ -5,0 +6 @@\n\
                    diff --git \"a/say \\\"hi\\\".rs\" \"b/say \\\"hi\\\".rs\"\n\
                    --- \"a/say \\\"hi\\\".rs\"\n\
                    +++ \"b/say \\\"hi\\\".rs\"\n\
                    @@ -1 +1 @@\n";
        let h = parse_hunks(diff);
        assert_eq!(h.keys().map(String::as_str).collect::<Vec<_>>(), ["my notes.rs", "say \"hi\".rs", "src/caf\u{e9}.rs"]);
        assert_eq!(h["my notes.rs"], vec![(6, 6)]);
        let old: Vec<String> = parse_removals(diff).into_iter().map(|r| r.old).collect();
        assert_eq!(old, ["src/caf\u{e9}.rs", "say \"hi\".rs"]);
        assert_eq!(unquote("plain/path.rs"), "plain/path.rs");
        assert_eq!(unquote("\"tab\\there\""), "tab\there");
    }

    // The patch ccc reads is the one it asks for, whatever the repository's config would make of it: an
    // external diff tool, colour, no prefixes or mnemonic ones, merged hunks - none of them reach the parsers
    #[test]
    fn a_hostile_diff_config_does_not_reach_the_parsers() {
        let dir = std::env::temp_dir().join(format!("ccc-diff-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        let body: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        fs::write(dir.join("a.rs"), &body).unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "base"]);
        // lines 3 and 7 change: two hunks, three unchanged lines apart
        fs::write(dir.join("a.rs"), body.replace("line 3\n", "line three\n").replace("line 7\n", "line seven\n")).unwrap();
        for (k, v) in [
            ("diff.external", "echo"),
            ("color.ui", "always"),
            ("color.diff", "always"),
            ("diff.noprefix", "true"),
            ("diff.mnemonicPrefix", "true"),
            ("diff.interHunkContext", "10"),
        ] {
            run(&["config", k, v]);
        }
        let patch = hunk_diff(&dir, &["HEAD"]).unwrap();
        let _ = fs::remove_dir_all(&dir);
        let h = parse_hunks(&patch);
        assert_eq!(h.get("a.rs"), Some(&vec![(3, 3), (7, 7)]), "patch read as:\n{patch}");
    }

    #[test]
    fn name_status_rename_splits_old_and_new() {
        let raw = b"M\0src/a.rs\0R100\0old/b.rs\0new/b.rs\0A\0c.rs\0";
        let got = parse_name_status(raw);
        assert_eq!(
            got,
            vec![
                ("modified".to_string(), "src/a.rs".to_string()),
                ("renamed".to_string(), "new/b.rs".to_string()),
                ("deleted".to_string(), "old/b.rs".to_string()),
                ("added".to_string(), "c.rs".to_string()),
            ]
        );
    }

    // a dotfile is never part of a change, whatever git says about it
    #[test]
    fn dotfiles_drop_out_of_both_parsers() {
        let raw = b"M\0.env\0M\0.ccc/map.json\0R100\0.github/ci.yml\0ci/ci.yml\0M\0src/a.rs\0";
        let got = parse_name_status(raw);
        assert_eq!(
            got,
            vec![
                ("renamed".to_string(), "ci/ci.yml".to_string()),
                ("modified".to_string(), "src/a.rs".to_string()),
            ],
            "a move out of a dot-directory keeps its new side only"
        );

        let diff = "\
diff --git a/.ccc/map.json b/.ccc/map.json
--- a/.ccc/map.json
+++ b/.ccc/map.json
@@ -1 +1,2 @@
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -3 +3 @@
diff --git a/web/.eslintrc.js b/web/.eslintrc.js
--- a/web/.eslintrc.js
+++ b/web/.eslintrc.js
@@ -9 +9 @@
";
        let h = parse_hunks(diff);
        assert_eq!(h.keys().collect::<Vec<_>>(), ["src/a.rs"]);
        assert_eq!(h["src/a.rs"], vec![(3, 3)]);
    }

    #[test]
    fn a_dotfile_is_any_path_with_a_dot_segment() {
        for p in [".env", ".ccc/map.json", ".github/workflows/ci.yml", "web/.eslintrc.js", "a\\.vscode\\mcp.json"] {
            assert!(is_dotfile(p), "{p} is a dotfile");
        }
        for p in ["src/a.rs", "./src/a.rs", "../x/a.rs", "web/app.config.js", "v1.2/notes.md"] {
            assert!(!is_dotfile(p), "{p} is not a dotfile");
        }
    }
}
