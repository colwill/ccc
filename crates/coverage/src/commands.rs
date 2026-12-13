use crate::coverage::TestSite;
use crate::model::{FileCache, TypeDef};
use crate::paths::path_str;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// Commands that run exactly the tests a list names - `ccc insights`' trigger list, or the optimal set `ccc changes`
// picks - for a CI job to paste rather than re-derive.
// Each is scoped to the project its tests belong to (the nearest go.mod, Cargo.toml, package.json, .csproj
// or pytest configuration above them), quotes every argument for a POSIX shell, and escapes every name for
// the pattern language its runner reads. Where nothing selects a test by name the command is null and says
// why: a command that quietly selects nothing reads as a pass.
pub fn commands(root: &Path, caches: &[FileCache], tests: &[&TestSite]) -> Vec<Value> {
    let files: BTreeMap<String, &FileCache> = caches.iter().map(|c| (path_str(&c.rel_path), c)).collect();
    // A command runs from the project its tests' files are in, so a test whose file the map does not hold - a
    // recorded fixture of another repository's, one recorded without its file - is run where it lives.
    let (here, elsewhere): (Vec<&TestSite>, Vec<&TestSite>) =
        tests.iter().copied().partition(|t| files.contains_key(&t.file));
    let mut out = by_runner(root, &files, &here);
    out.extend(not_here(&elsewhere));
    out
}

// one command per runner and project, for tests in files the map holds
fn by_runner(root: &Path, files: &BTreeMap<String, &FileCache>, tests: &[&TestSite]) -> Vec<Value> {
    // one family per runner: a jest project's .ts and .tsx tests are one command
    let mut by_family: BTreeMap<&str, Vec<&TestSite>> = BTreeMap::new();
    for t in tests {
        let family = match t.language {
            "javascript" | "typescript" | "tsx" => "node",
            other => other,
        };
        by_family.entry(family).or_default().push(t);
    }
    let mut out = Vec::new();
    for (family, mut tests) in by_family {
        tests.sort();
        tests.dedup();
        let found = match family {
            "python" => pytest(root, files, &tests),
            "go" => go(root, &tests),
            "rust" => cargo(root, &tests),
            "node" => node(root, &tests),
            "cpp" => vec![ctest(&tests)],
            "csharp" => dotnet(root, files, &tests),
            "zig" => zig(&tests),
            "odin" => odin(&tests),
            "c" => vec![Command::none(
                tests.len(),
                "C tests run from the executable that registers them (Unity, cmocka and their kin): no runner \
                 selects one by name"
                    .to_string(),
            )],
            _ => vec![Command::none(tests.len(), format!("no test runner is known for {family}"))],
        };
        let language = languages(&tests);
        out.extend(found.into_iter().map(|c| {
            let language = c.language.clone().unwrap_or_else(|| language.clone());
            c.json(&language)
        }));
    }
    out
}

// No command for tests this repository does not hold: one entry per file, saying where they are
fn not_here(tests: &[&TestSite]) -> Vec<Value> {
    let mut by_file: BTreeMap<&str, BTreeSet<&TestSite>> = BTreeMap::new();
    for t in tests {
        by_file.entry(t.file.as_str()).or_default().insert(t);
    }
    by_file
        .into_iter()
        .map(|(file, tests)| {
            let tests: Vec<&TestSite> = tests.into_iter().collect();
            let reason = if file.is_empty() {
                "recorded without its file: nothing says which project's runner would select it".to_string()
            } else {
                format!(
                    "recorded in {file}, which this repository does not hold - another repository's test, or one \
                     removed since the recording: run it where it lives"
                )
            };
            Command::none(tests.len(), reason).json(&languages(&tests))
        })
        .collect()
}

// the languages of the tests one command selects, as one label
fn languages(tests: &[&TestSite]) -> String {
    let languages: BTreeSet<&str> = tests.iter().map(|t| t.language).collect();
    languages.into_iter().collect::<Vec<_>>().join("/")
}

// one command, or the reason there is none
struct Command {
    command: Option<String>,
    selects: usize,
    // what the command cannot promise - or, with no command, why there is none
    note: String,
    // the languages it runs, where they are fewer than its runner family's: a package's own
    language: Option<String>,
}

impl Command {
    fn run(command: String, selects: usize, caveat: &str) -> Command {
        Command { command: Some(command), selects, note: caveat.to_string(), language: None }
    }

    fn none(selects: usize, reason: String) -> Command {
        Command { command: None, selects, note: reason, language: None }
    }

    fn of(self, tests: &[&TestSite]) -> Command {
        Command { language: Some(languages(tests)), ..self }
    }

    fn json(self, language: &str) -> Value {
        match self.command {
            Some(command) => json!({
                "language": language, "command": command, "selects": self.selects, "caveat": self.note,
            }),
            None => json!({
                "language": language, "command": null, "selects": self.selects, "reason": self.note,
            }),
        }
    }
}

// pytest's own rootdir markers, and a python project's
const PYTEST_ROOTS: &[&str] = &["pytest.ini", ".pytest.ini", "pyproject.toml", "tox.ini", "setup.cfg", "setup.py"];

// pytest node ids - `tests/test_api.py::TestRefund::test_full` - run from the project the tests are in
fn pytest(root: &Path, files: &BTreeMap<String, &FileCache>, tests: &[&TestSite]) -> Vec<Command> {
    // per project: its node ids - a bare path for a file run whole - how many tests they select, and whether a
    // test the map could not place made its file one run whole
    let mut by_dir: BTreeMap<String, (BTreeSet<String>, usize, bool)> = BTreeMap::new();
    for t in tests {
        let dir = nearest(root, &t.file, |d| PYTEST_ROOTS.iter().any(|f| d.join(f).is_file())).unwrap_or_default();
        let cache = files.get(&t.file).copied();
        let file = rel_to(&dir, &t.file);
        let placed = placed(cache, t);
        let (ids, selects, whole) = by_dir.entry(dir).or_default();
        ids.insert(if placed { node_id(cache, t, file) } else { file });
        *selects += 1;
        *whole |= !placed;
    }
    by_dir
        .into_iter()
        .map(|(dir, (ids, selects, whole))| {
            // a file run whole runs every test in it
            let args: Vec<String> = ids
                .iter()
                .filter(|i| i.split_once("::").map_or(true, |(file, _)| !ids.contains(file)))
                .map(|i| sh(i))
                .collect();
            let mut caveat = String::from(
                "node ids select exactly these tests, every parametrised case of each; it runs where the project's \
                 pytest configuration is",
            );
            if whole {
                caveat.push_str(
                    "; a recorded test the map cannot place at one definition - a method name several classes of \
                     its file share, the probe naming it without its class, or a name its file does not define, \
                     such as a test its class inherits - runs with its whole file, which pytest collected it from",
                );
            }
            Command::run(in_dir(&dir, format!("pytest {}", args.join(" "))), selects, &caveat)
        })
        .collect()
}

// Whether `t` sits at one definition of its file. A test the source shows always does; a recorded one does where
// the map pinned it. Without the file's map there is nothing to say otherwise.
fn placed(c: Option<&FileCache>, t: &TestSite) -> bool {
    c.map_or(true, |c| c.funcs.iter().any(|f| f.name == t.name && f.line == t.line && f.owner == t.owner))
}

// `file::Outer::Inner::test_x`, the classes as the map nests them
fn node_id(c: Option<&FileCache>, t: &TestSite, mut id: String) -> String {
    if let Some(owner) = &t.owner {
        for class in owner_path(c, owner, t.line) {
            id.push_str("::");
            id.push_str(&class);
        }
    }
    id.push_str("::");
    id.push_str(&t.name);
    id
}

// `go test` per package - a test's name is unique only within its package - from the module it is in
fn go(root: &Path, tests: &[&TestSite]) -> Vec<Command> {
    // (module dir, package dir) -> (tests, examples and fuzz targets; benchmarks)
    type Names<'a> = (BTreeSet<&'a str>, BTreeSet<&'a str>);
    let mut by_pkg: BTreeMap<(Option<String>, String), Names> = BTreeMap::new();
    for t in tests {
        let module = nearest(root, &t.file, |d| d.join("go.mod").is_file());
        let (runs, benches) = by_pkg.entry((module, parent(&t.file))).or_default();
        if t.name.starts_with("Benchmark") {
            benches.insert(&t.name);
        } else {
            runs.insert(&t.name);
        }
    }
    by_pkg
        .into_iter()
        .map(|((module, pkg), (runs, benches))| {
            let selects = runs.len() + benches.len();
            let Some(module) = module else {
                return Command::none(selects, format!("no go.mod above {}: `go test` runs inside a module", show(&pkg)));
            };
            let target = match rel_to(&module, &pkg) {
                rel if rel.is_empty() => ".".to_string(),
                rel => format!("./{rel}"),
            };
            let mut args: Vec<String> = vec!["go".into()];
            if !module.is_empty() {
                args.extend(["-C".into(), sh(&module)]);
            }
            // `-run '^$'` runs no test when only benchmarks were asked for
            args.extend(["test".into(), "-run".into(), sh(&anchored(&runs))]);
            if !benches.is_empty() {
                args.extend(["-bench".into(), sh(&anchored(&benches))]);
            }
            args.push(sh(&target));
            Command::run(args.join(" "), selects, "anchored, so only these run - benchmarks through `-bench`, examples only where they have an output comment")
        })
        .collect()
}

// `cargo test` scoped to the crate the tests are in
fn cargo(root: &Path, tests: &[&TestSite]) -> Vec<Command> {
    let mut by_crate: BTreeMap<Option<(String, String)>, BTreeSet<&str>> = BTreeMap::new();
    for t in tests {
        by_crate.entry(rust_crate(root, &t.file)).or_default().insert(&t.name);
    }
    by_crate
        .into_iter()
        .map(|(krate, names)| {
            let scope = match &krate {
                Some((dir, name)) if dir.is_empty() => format!(" -p {}", sh(name)),
                // a crate below the root may belong to the root's workspace or to one of its own
                Some((dir, _)) => format!(" --manifest-path {}", sh(&format!("{dir}/Cargo.toml"))),
                None => String::new(),
            };
            let filters: Vec<String> = names.iter().map(|n| sh(n)).collect();
            Command::run(
                format!("cargo test{scope} -- {}", filters.join(" ")),
                names.len(),
                "substring filters, never `--exact` (that wants each test's module path): a name inside another \
                 test's selects both, erring toward running more. Several filters need Rust 1.68+.",
            )
        })
        .collect()
}

// The nearest crate above `file`: its directory and the name its manifest gives it. A workspace's own
// manifest names no package and is passed over.
fn rust_crate(root: &Path, file: &str) -> Option<(String, String)> {
    let mut name = None;
    let dir = nearest(root, file, |d| {
        let text = fs::read_to_string(d.join("Cargo.toml")).ok();
        name = text.and_then(|t| crate::manifest::manifest_identity("Cargo.toml", &t));
        name.is_some()
    })?;
    Some((dir, name?))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Runner {
    Jest,
    Vitest,
    Mocha,
    Playwright,
    NodeTest,
    Bun,
}

impl Runner {
    fn label(self) -> &'static str {
        match self {
            Runner::Jest => "jest",
            Runner::Vitest => "vitest",
            Runner::Mocha => "mocha",
            Runner::Playwright => "playwright",
            Runner::NodeTest => "node --test",
            Runner::Bun => "bun test",
        }
    }
}

// what a `test` script names, and what a package installs, for each runner
const SCRIPT_WORDS: &[(&str, Runner)] = &[
    ("vitest", Runner::Vitest),
    ("jest", Runner::Jest),
    ("mocha", Runner::Mocha),
    ("playwright", Runner::Playwright),
    ("node --test", Runner::NodeTest),
    ("bun test", Runner::Bun),
];
const PACKAGES: &[(&str, Runner)] = &[
    ("vitest", Runner::Vitest),
    ("jest", Runner::Jest),
    ("mocha", Runner::Mocha),
    ("@playwright/test", Runner::Playwright),
];

// The runner a package's tests run under, from its package.json: the one its `test` script names, else the
// one it installs - and when that is not one runner, no command rather than a pick among them.
fn js_runner(dir: &Path) -> Result<(Runner, Vec<Runner>), String> {
    let text = fs::read_to_string(dir.join("package.json")).map_err(|_| "its package.json does not read".to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "its package.json does not parse".to_string())?;
    let script = v["scripts"]["test"].as_str().unwrap_or_default();
    let scripted: BTreeSet<Runner> =
        SCRIPT_WORDS.iter().filter(|(word, _)| script.contains(word)).map(|&(_, r)| r).collect();
    let installed: BTreeSet<Runner> = PACKAGES
        .iter()
        .filter(|(pkg, _)| ["devDependencies", "dependencies"].iter().any(|k| v[k].get(pkg).is_some()))
        .map(|&(_, r)| r)
        .collect();
    let chosen = match (scripted.len(), installed.len()) {
        (1, _) => scripted.iter().next().copied(),
        (0, 1) => installed.iter().next().copied(),
        _ => None,
    };
    match chosen {
        Some(r) => Ok((r, installed.into_iter().filter(|&o| o != r).collect())),
        None => {
            let named: BTreeSet<Runner> = scripted.union(&installed).copied().collect();
            if named.is_empty() {
                return Err("its package.json names no test runner".to_string());
            }
            let names: Vec<&str> = named.iter().map(|r| r.label()).collect();
            Err(format!(
                "its package.json names several test runners ({}) and does not say which runs these files",
                names.join(", ")
            ))
        }
    }
}

// the package's runner, on exactly these files, selecting these titles
fn node(root: &Path, tests: &[&TestSite]) -> Vec<Command> {
    let mut by_pkg: BTreeMap<Option<String>, Vec<&TestSite>> = BTreeMap::new();
    for t in tests {
        by_pkg.entry(nearest(root, &t.file, |d| d.join("package.json").is_file())).or_default().push(t);
    }
    by_pkg
        .into_iter()
        .map(|(pkg, tests)| {
            let Some(dir) = pkg else {
                return Command::none(tests.len(), "no package.json above these tests names their runner".to_string())
                    .of(&tests);
            };
            let (runner, others) = match js_runner(&root.join(&dir)) {
                Ok(found) => found,
                Err(why) => return Command::none(tests.len(), format!("{why} ({})", show(&dir))).of(&tests),
            };
            let files: BTreeSet<String> = tests.iter().map(|t| rel_to(&dir, &t.file)).collect();
            let files: Vec<String> = files.iter().map(|f| sh(f)).collect();
            let files = files.join(" ");
            let titles: BTreeSet<String> = tests.iter().map(|t| title_pattern(&t.name)).collect();
            let pattern = titles.into_iter().collect::<Vec<_>>().join("|");
            let command = match runner {
                Runner::Jest => format!("npx jest --runTestsByPath {files} -t {}", sh(&pattern)),
                Runner::Vitest => format!("npx vitest run {files} -t {}", sh(&pattern)),
                Runner::Mocha => format!("npx mocha {files} --grep {}", sh(&pattern)),
                Runner::Playwright => format!("npx playwright test {files} -g {}", sh(&pattern)),
                Runner::NodeTest => format!("node --test {} {files}", sh(&format!("--test-name-pattern={pattern}"))),
                Runner::Bun => format!("bun test {files} -t {}", sh(&pattern)),
            };
            let mut caveat = "the pattern matches each title within the suites' full test names, so a title inside \
                              another one in these files selects both; `test.each` placeholders match anything"
                .to_string();
            if !others.is_empty() {
                let names: Vec<&str> = others.iter().map(|r| r.label()).collect();
                caveat.push_str(&format!(
                    ". The package also installs {}: a test file that runs under it will not run here",
                    names.join(", ")
                ));
            }
            Command::run(in_dir(&dir, command), tests.len(), &caveat).of(&tests)
        })
        .collect()
}

// A registered test's title as the regular expression its runner matches test names with: escaped, with
// every placeholder `test.each` fills in (`%s`, `%#`, `$amount`, a template's `${n}`) matching anything
fn title_pattern(name: &str) -> String {
    let title = name.split_once("(\"").and_then(|(_, rest)| rest.strip_suffix("\")")).unwrap_or(name);
    let mut out = String::new();
    let mut chars = title.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '%' => match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    out.push('%');
                }
                Some(p) if "psdifjoO#$".contains(p) => {
                    chars.next();
                    out.push_str(".*");
                }
                _ => out.push('%'),
            },
            '$' => match chars.peek().copied() {
                Some('{') => {
                    let mut depth = 0usize;
                    for n in chars.by_ref() {
                        match n {
                            '{' => depth += 1,
                            '}' if depth <= 1 => break,
                            '}' => depth -= 1,
                            _ => {}
                        }
                    }
                    out.push_str(".*");
                }
                Some(p) if p.is_alphabetic() || p == '_' => {
                    while chars.peek().is_some_and(|n| n.is_alphanumeric() || *n == '_' || *n == '.') {
                        chars.next();
                    }
                    out.push_str(".*");
                }
                _ => out.push_str("\\$"),
            },
            c if "\\^.*+?()[]{}|".contains(c) => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

// `ctest` by the names discovery registers: gtest's `Suite.Name`, catch2's title
fn ctest(tests: &[&TestSite]) -> Command {
    let names: BTreeSet<String> = tests.iter().map(|t| ctest_pattern(&t.name)).collect();
    Command::run(
        format!("ctest -R {}", sh(&names.into_iter().collect::<Vec<_>>().join("|"))),
        tests.len(),
        "ctest selects by registered name - gtest's `Suite.Name` as gtest_discover_tests registers it, typed and \
         parameterised instances included, catch2's title as catch_discover_tests does. Run it in the build \
         directory; a suite registered as one executable is selected by that executable's name instead.",
    )
}

// gtest's `Suite.Name` also matches its typed (`Suite/0.Name`) and parameterised (`P/Suite.Name/0`) forms
fn ctest_pattern(name: &str) -> String {
    let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    match name.split_once('.') {
        Some((suite, test)) if ident(suite) && ident(test) => format!("{suite}(/[^.]*)?\\.{test}"),
        _ => escape(name, "\\^$.*+?()[]|"),
    }
}

// `dotnet test` on the project the tests are in, by each test's fully qualified name
fn dotnet(root: &Path, files: &BTreeMap<String, &FileCache>, tests: &[&TestSite]) -> Vec<Command> {
    let mut by_project: BTreeMap<Result<Option<String>, String>, BTreeSet<String>> = BTreeMap::new();
    for t in tests {
        by_project.entry(csproj(root, &t.file)).or_default().insert(csharp_clause(files.get(&t.file).copied(), t));
    }
    by_project
        .into_iter()
        .map(|(project, clauses)| {
            let project = match project {
                Ok(p) => p,
                Err(why) => return Command::none(clauses.len(), why),
            };
            let target = project.map(|p| format!(" {}", sh(&p))).unwrap_or_default();
            let filter = clauses.iter().cloned().collect::<Vec<_>>().join("|");
            Command::run(
                format!("dotnet test{target} --filter {}", sh(&filter)),
                clauses.len(),
                "`FullyQualifiedName~` matches the name as part of the full one, so a parameterised case's arguments \
                 still match - and a method whose name extends another's is selected with it",
            )
        })
        .collect()
}

// `Namespace.Outer+Inner.Method` where the file declares one namespace, else `Outer+Inner.Method`
fn csharp_clause(c: Option<&FileCache>, t: &TestSite) -> String {
    let Some(owner) = &t.owner else {
        return format!("Name={}", escape(&t.name, FILTER_SPECIAL));
    };
    let types = owner_path(c, owner, t.line).join("+");
    let full = match c.map(|c| &c.modules[..]) {
        Some([namespace]) => format!("{namespace}.{types}.{}", t.name),
        _ => format!("{types}.{}", t.name),
    };
    format!("FullyQualifiedName~{}", escape(&full, FILTER_SPECIAL))
}

// what `dotnet test --filter` reads as syntax inside a value
const FILTER_SPECIAL: &str = "\\()&|=!~";

// The nearest directory above `file` holding a project file, and that file - an error where it holds several,
// since `dotnet test` will not pick. `Ok(None)` with none at all: the root's solution is all there is.
fn csproj(root: &Path, file: &str) -> Result<Option<String>, String> {
    let mut found: Vec<String> = Vec::new();
    let dir = nearest(root, file, |d| {
        found = fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".csproj"))
            .collect();
        !found.is_empty()
    });
    let Some(dir) = dir else { return Ok(None) };
    match &found[..] {
        [one] => Ok(Some(if dir.is_empty() { one.clone() } else { format!("{dir}/{one}") })),
        _ => Err(format!("{} holds several project files, and nothing says which builds these tests", show(&dir))),
    }
}

// `zig test` on each file, filtered by title
fn zig(tests: &[&TestSite]) -> Vec<Command> {
    let mut by_file: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for t in tests {
        let title = t.name.strip_prefix("test(\"").and_then(|r| r.strip_suffix("\")")).unwrap_or(&t.name);
        by_file.entry(&t.file).or_default().insert(title);
    }
    by_file
        .into_iter()
        .map(|(file, titles)| {
            let filters: Vec<String> = titles.iter().map(|t| format!("--test-filter {}", sh(t))).collect();
            Command::run(
                format!("zig test {} {}", sh(file), filters.join(" ")),
                titles.len(),
                "`--test-filter` matches titles by substring; a file that reaches its imports through build.zig \
                 runs under `zig build test` instead",
            )
        })
        .collect()
}

// `odin test` on each package directory, by procedure name
fn odin(tests: &[&TestSite]) -> Vec<Command> {
    let mut by_dir: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for t in tests {
        by_dir.entry(parent(&t.file)).or_default().insert(&t.name);
    }
    by_dir
        .into_iter()
        .map(|(dir, names)| {
            let define = format!("-define:ODIN_TEST_NAMES={}", names.iter().copied().collect::<Vec<_>>().join(","));
            Command::run(
                format!("odin test {} {}", sh(if dir.is_empty() { "." } else { &dir }), sh(&define)),
                names.len(),
                "`ODIN_TEST_NAMES` takes procedure names, optionally `package.name`",
            )
        })
        .collect()
}

// The classes a method sits in, outermost first, as the file's types place them: `Outer`, `Inner` for a test
// in a nested class. Without a record of the owner's type, just the owner.
fn owner_path(c: Option<&FileCache>, owner: &str, line: usize) -> Vec<String> {
    let Some(c) = c else { return vec![owner.to_string()] };
    let holds = |t: &TypeDef, line: usize| {
        let (start, end) = t.span();
        start <= line && line <= end
    };
    let classes = |t: &&TypeDef| matches!(t.kind.as_str(), "class" | "struct");
    let Some(own) = c.types.iter().filter(classes).filter(|t| t.name == owner && holds(t, line)).min_by_key(|t| t.span().1 - t.span().0)
    else {
        return vec![owner.to_string()];
    };
    let mut outer: Vec<&TypeDef> = c
        .types
        .iter()
        .filter(classes)
        .filter(|t| !std::ptr::eq(*t, own) && holds(t, own.line) && holds(t, own.span().1))
        .collect();
    outer.sort_by_key(|t| t.span().0);
    outer.iter().map(|t| t.name.clone()).chain([own.name.clone()]).collect()
}

// The nearest directory from `file`'s own up to the root that `holds` accepts, relative to the root - `""`
// for the root itself. `None` when none does.
fn nearest(root: &Path, file: &str, mut holds: impl FnMut(&Path) -> bool) -> Option<String> {
    let mut dir = Path::new(file).parent();
    while let Some(d) = dir {
        if holds(&root.join(d)) {
            return Some(path_str(d));
        }
        dir = d.parent();
    }
    None
}

// the directory a file is in, relative to the root - `""` for the root
fn parent(file: &str) -> String {
    Path::new(file).parent().map(path_str).unwrap_or_default()
}

// `path` as seen from `dir`, both relative to the root
fn rel_to(dir: &str, path: &str) -> String {
    if dir.is_empty() {
        return path.to_string();
    }
    if path == dir {
        return String::new();
    }
    path.strip_prefix(&format!("{dir}/")).unwrap_or(path).to_string()
}

// a directory as a reader sees it
fn show(dir: &str) -> String {
    if dir.is_empty() { "the root".to_string() } else { dir.to_string() }
}

// `cmd` run in `dir`, in a subshell so the change of directory ends with it
fn in_dir(dir: &str, cmd: String) -> String {
    if dir.is_empty() { cmd } else { format!("(cd {} && {cmd})", sh(dir)) }
}

// `^(A|B)$` over names, escaped
fn anchored(names: &BTreeSet<&str>) -> String {
    let names: Vec<String> = names.iter().map(|n| escape(n, "\\^$.*+?()[]{}|")).collect();
    if names.is_empty() { "^$".to_string() } else { format!("^({})$", names.join("|")) }
}

// `special` characters of `s` behind a backslash
fn escape(s: &str, special: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if special.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

// One shell word: bare when it holds nothing a POSIX shell reads, single-quoted otherwise
fn sh(word: &str) -> String {
    let bare = !word.is_empty()
        && !word.starts_with(['=', '~', '-'])
        && word.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:@+,=".contains(c));
    if bare {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(name: &str, file: &str, language: &'static str, owner: Option<&str>) -> TestSite {
        TestSite { name: name.into(), file: file.into(), line: 1, language, owner: owner.map(Into::into) }
    }

    // the commands for tests whose files the map is taken to hold, without building one
    fn command(root: &Path, tests: &[TestSite]) -> Vec<Value> {
        let refs: Vec<&TestSite> = tests.iter().collect();
        by_runner(root, &BTreeMap::new(), &refs)
    }

    // a throwaway tree that goes with the value
    struct Tree(std::path::PathBuf);
    impl Tree {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn tree(tag: &str, files: &[(&str, &str)]) -> Tree {
        let root = std::env::temp_dir().join(format!("ccc-commands-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (path, body) in files {
            let p = root.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        Tree(root)
    }

    #[test]
    fn a_word_a_shell_reads_is_quoted_and_a_quote_survives() {
        assert_eq!(sh("tests/test_api.py::test_refund"), "tests/test_api.py::test_refund");
        assert_eq!(sh("^(TestFee)$"), "'^(TestFee)$'");
        assert_eq!(sh("it's $HOME `x`"), "'it'\\''s $HOME `x`'");
        assert_eq!(sh(""), "''");
    }

    #[test]
    fn a_title_is_escaped_and_its_placeholders_match_anything() {
        assert_eq!(title_pattern("it(\"charges (with fee) $5.00\")"), "charges \\(with fee\\) \\$5\\.00");
        assert_eq!(title_pattern("test(\"adds %i + %i = %d\")"), "adds .* \\+ .* = .*");
        assert_eq!(title_pattern("test(\"$a plus ${b.c} is 100%%\")"), ".* plus .* is 100%");
    }

    #[test]
    fn pytest_selects_node_ids_from_the_project_the_tests_are_in() {
        let dir = tree("pytest", &[("svc/pyproject.toml", "[tool.pytest.ini_options]\n")]);
        let tests = [
            site("test_refund", "svc/tests/test_api.py", "python", None),
            site("test_full", "svc/tests/test_api.py", "python", Some("TestRefund")),
            site("test_root", "tests/test_x.py", "python", None),
        ];
        let v = command(dir.path(), &tests);
        let cmds: Vec<&str> = v.iter().map(|c| c["command"].as_str().unwrap()).collect();
        assert_eq!(
            cmds,
            [
                "pytest tests/test_x.py::test_root",
                "(cd svc && pytest tests/test_api.py::TestRefund::test_full tests/test_api.py::test_refund)",
            ]
        );
    }

    #[test]
    fn a_recorded_test_the_map_cannot_place_runs_its_file_and_one_held_elsewhere_has_no_command() {
        let dir = tree(
            "held",
            &[
                ("pyproject.toml", "[tool.pytest.ini_options]\n"),
                ("tests/test_api.py", "class TestA:\n    def test_full(self):\n        pass\n\n\nclass TestB:\n    def test_full(self):\n        pass\n\n\ndef test_one():\n    pass\n"),
                ("tests/test_b.py", "from tests.base import Base\n\n\nclass TestC(Base):\n    pass\n\n\ndef test_c():\n    pass\n"),
                ("tests/test_d.py", "class TestD:\n    def test_d(self):\n        pass\n"),
            ],
        );
        let caches = crate::scan::build_caches(dir.path(), &crate::scan::collect_files(dir.path()).unwrap());
        // a test the source shows, at the line and class the map gives it
        let shown = |file: &str, name: &str| {
            let c = caches.iter().find(|c| path_str(&c.rel_path) == file).unwrap();
            let f = c.funcs.iter().find(|f| f.name == name).unwrap();
            TestSite { name: name.into(), file: file.into(), line: f.line, language: "python", owner: f.owner.clone() }
        };
        // a recorded test the map did not pin
        let recorded = |file: &str, name: &str, language| TestSite { name: name.into(), file: file.into(), line: 0, language, owner: None };
        let tests = [
            // a method name two classes share, recorded without its class - beside a test of the same file
            recorded("tests/test_api.py", "test_full", "python"),
            shown("tests/test_api.py", "test_one"),
            // a name the file does not define - inherited from `Base` - beside one it does
            recorded("tests/test_b.py", "test_inherited", "python"),
            shown("tests/test_b.py", "test_c"),
            shown("tests/test_d.py", "test_d"),
            // another repository's test, and one recorded without its file
            recorded("payments/tests/test_refund.py", "test_refund", "python"),
            recorded("", "TestSmoke", "go"),
        ];
        let refs: Vec<&TestSite> = tests.iter().collect();
        let v = commands(dir.path(), &caches, &refs);
        assert_eq!(v.len(), 3, "{v:?}");
        assert_eq!(v[0]["command"], "pytest tests/test_api.py tests/test_b.py tests/test_d.py::TestD::test_d");
        assert_eq!(v[0]["selects"], 5);
        assert!(v[0]["caveat"].as_str().unwrap().contains("whole file"), "{}", v[0]);
        assert_eq!((&v[1]["command"], &v[1]["language"]), (&Value::Null, &json!("go")));
        assert!(v[1]["reason"].as_str().unwrap().contains("without its file"), "{}", v[1]);
        assert_eq!((&v[2]["command"], &v[2]["language"]), (&Value::Null, &json!("python")));
        assert!(v[2]["reason"].as_str().unwrap().contains("payments/tests/test_refund.py"), "{}", v[2]);
    }

    #[test]
    fn go_runs_each_package_from_its_module_and_benchmarks_by_bench() {
        let dir = tree("go", &[("svc/go.mod", "module example.com/svc\n")]);
        let tests = [
            site("TestFee", "svc/billing/fee_test.go", "go", None),
            site("BenchmarkFee", "svc/billing/fee_test.go", "go", None),
            site("TestRoot", "svc/root_test.go", "go", None),
            site("TestLost", "tools/x_test.go", "go", None),
        ];
        let v = command(dir.path(), &tests);
        let cmds: Vec<Value> = v.iter().map(|c| c["command"].clone()).collect();
        assert_eq!(
            cmds,
            [
                Value::Null,
                json!("go -C svc test -run '^(TestRoot)$' ."),
                json!("go -C svc test -run '^(TestFee)$' -bench '^(BenchmarkFee)$' ./billing"),
            ]
        );
        assert!(v[0]["reason"].as_str().unwrap().contains("go.mod"), "{}", v[0]);
    }

    #[test]
    fn cargo_scopes_to_the_crate_and_a_workspace_manifest_is_passed_over() {
        let dir = tree(
            "cargo",
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"crates/money\"]\n"),
                ("crates/money/Cargo.toml", "[package]\nname = \"money\"\n"),
            ],
        );
        let tests = [site("charges", "crates/money/src/lib.rs", "rust", None)];
        let v = command(dir.path(), &tests);
        assert_eq!(v[0]["command"], "cargo test --manifest-path crates/money/Cargo.toml -- charges");
    }

    #[test]
    fn a_package_s_runner_comes_from_its_script_and_several_installed_name_none() {
        let dir = tree(
            "node",
            &[
                ("web/package.json", r#"{"scripts":{"test":"vitest run"},"devDependencies":{"vitest":"1","@playwright/test":"1"}}"#),
                ("api/package.json", r#"{"devDependencies":{"jest":"29"}}"#),
                ("both/package.json", r#"{"devDependencies":{"jest":"29","mocha":"10"}}"#),
            ],
        );
        let tests = [
            site("it(\"renders 'it'\")", "web/src/a.test.tsx", "tsx", None),
            site("test(\"charges\")", "web/src/b.test.ts", "typescript", None),
            site("describe(\"billing\")", "api/test/billing.test.js", "javascript", None),
            site("it(\"x\")", "both/x.test.js", "javascript", None),
        ];
        let v = command(dir.path(), &tests);
        let by_lang: Vec<(&str, &Value)> = v.iter().map(|c| (c["language"].as_str().unwrap(), &c["command"])).collect();
        assert_eq!(by_lang[0].1, "(cd api && npx jest --runTestsByPath test/billing.test.js -t billing)");
        assert_eq!(by_lang[1].1, &Value::Null);
        assert!(v[1]["reason"].as_str().unwrap().contains("jest, mocha"), "{}", v[1]);
        assert_eq!(
            by_lang[2].1,
            "(cd web && npx vitest run src/a.test.tsx src/b.test.ts -t 'charges|renders '\\''it'\\''')"
        );
        assert_eq!((by_lang[0].0, by_lang[2].0), ("javascript", "tsx/typescript"));
        assert!(v[2]["caveat"].as_str().unwrap().contains("playwright"), "{}", v[2]);
    }

    #[test]
    fn dotnet_filters_by_full_name_on_the_project_and_ctest_by_registered_name() {
        let dir = tree("dotnet", &[("Billing.Tests/Billing.Tests.csproj", "<Project/>")]);
        let tests = [site("Charges", "Billing.Tests/FeeTests.cs", "csharp", Some("FeeTests"))];
        let v = command(dir.path(), &tests);
        assert_eq!(
            v[0]["command"],
            // zsh's extended glob reads `~` anywhere in a word
            "dotnet test Billing.Tests/Billing.Tests.csproj --filter 'FullyQualifiedName~FeeTests.Charges'"
        );
        let v = command(dir.path(), &[site("Charge.Works", "t/c_test.cpp", "cpp", None), site("prices (round)", "t/c_test.cpp", "cpp", None)]);
        assert_eq!(v[0]["command"], "ctest -R 'Charge(/[^.]*)?\\.Works|prices \\(round\\)'");
        let v = command(dir.path(), &[site("test_charge", "t/test_c.c", "c", None)]);
        assert_eq!(v[0]["command"], Value::Null);
    }
}
