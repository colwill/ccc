# ccc CLI

Each section covers a ccc command: what it is for, how to call it, and every option it takes. Commands that take a `PATH` treat it as the project root, and it defaults to the current directory.

The `ccc` binary does the analysis. Serving the map, the edit tools, the visualiser, transcript reports and replays are [plugins](#plugins) you add with `ccc add`.

## Quick start

```sh
ccc add server edit vis                                         # serving, ccc's edit tools and the visualiser
ccc init                                                        # work out .ccc/map.json from the tree
ccc run                                                         # serve the map on 127.0.0.1:6767
claude mcp add --transport http ccc http://127.0.0.1:6767/mcp   # Claude Code
copilot mcp add --transport http ccc http://127.0.0.1:6767/mcp  # Copilot
```

Then tell your agent to use the `ccc` MCP tools. [Developers And Agents](Advanced.md#agents) has an `AGENTS.md` block that does this.

## Commands

| Command | For | Comes with |
|---|---|---|
| [`ccc install`](#ccc-install) | Putting the binary on your `PATH` | |
| [`ccc add`](#ccc-add) | Adding plugins from a ccc release | |
| [`ccc remove`](#ccc-remove) | Taking added plugins off this machine | |
| [`ccc plugins`](#ccc-plugins) | Which plugins are here, and what a release carries | |
| [`ccc init`](#ccc-init) | Setting up `.ccc/`: the service map, and the surface other repositories read | |
| [`ccc run`](#ccc-run) | Serving the map to agents (MCP) and people (the visualiser) | `server` |
| [`ccc changes`](#ccc-changes) | What a branch changed, function by function, and which services it puts at risk | |
| [`ccc insights`](#ccc-insights) | The full analysis as JSON, including which tests to run for the branch | |
| [`ccc probe`](#ccc-probe) | A copy of the project that records which tests ran which functions | |
| [`ccc deps`](#ccc-deps) | What a branch did to the dependency tree | |
| [`ccc audit`](#ccc-audit) | Known vulnerabilities in your locked dependencies | |
| [`ccc sast`](#ccc-sast) | Security risks in your own source | |
| [`ccc prompts`](#ccc-prompts) | Which agent request produced each change | |
| [`ccc pr-summary`](#ccc-pr-summary) | A pull request description built from those requests | `agents` |
| [`ccc violations`](#ccc-violations) | Where agents broke ccc's rules, read from their transcripts | `agents` |
| [`ccc replay`](#ccc-replay) | Recording and saving replays of agent sessions | `replay` |
| [`ccc voice`](#ccc-voice) | The narration voice replays are read with | `replay` |
| [`ccc login`](#ccc-login) | Signing in to runccc, for team-encrypted replays | `replay` |
| [`ccc logout`](#ccc-logout) | Signing out of runccc | `replay` |
| [`ccc whoami`](#ccc-whoami) | Who is signed in, and where this repository's replays are encrypted to | `replay` |
| [`ccc scan`](#ccc-scan) | Writing the map to disk as markdown | |
| [`ccc tokenize`](#ccc-tokenize) | Writing the map as a pre-encoded token stream | |

A command that comes with a plugin not added here says which one to add.

## Options every command takes

| Option | What it does |
|---|---|
| `--ignore-skip` | Treat every `ccc:skip` comment as an ordinary comment, so the code it marks is mapped, searched, measured and edited like the rest. |
| `--no-parse-cache` | Parse every file again instead of reusing the parse kept from an earlier run. |
| `--observed SRC` | Also read [observed coverage](#observed-coverage) records from `SRC`: a file, a directory or a URL. Repeatable. |
| `-h`, `--help` | Show the command's help. |
| `-V`, `--version` | Print the version (top level only: `ccc --version`). |

A `ccc:skip` comment removes code from the analysis. Placed directly above a function, or inside its body, it skips that function. Anywhere else at file level, including the top of the file, it skips the whole file.

Every command maps the same files. They are the source files in a language ccc reads, with these exceptions:

- Anything your `.gitignore` excludes is left out.
- Dot-directories and `node_modules`, `venv`, `.venv` and `__pycache__` are left out.
- Files over 2,000,000 bytes are left out.
- Directories named `target`, `dist`, `build`, `out` or `vendor` are read for what git tracks, or would track, in them. A Go package called `build` or a vendored dependency checked into git is mapped. A `target/` your `.gitignore` excludes is not. Outside a git repository nothing says which of those files are source, so these directories are skipped by name.

[`ccc scan`](#ccc-scan) lists every source file it passes over, and why: a build directory outside git, a file that is too large or isn't UTF-8, one withdrawn by `ccc:skip`, or one that didn't parse.

Every command reuses parses from earlier runs. Each file's parse is stored under a hash of its language and its text, so a file that hasn't changed is read back instead of parsed. A copy, a rename or another checkout of the same file reuses the same entry. The parses live in your user cache directory (`~/.cache/ccc/parses` on Linux, `~/Library/Caches/ccc/parses` on macOS, `%LOCALAPPDATA%\ccc\cache\parses` on Windows), never in the project. Each build of `ccc` keeps its own, and only the four most recently used builds are kept. Set `CCC_CACHE_DIR` to put them somewhere else, for example a directory your CI caches between runs.

## Plugins

Everything a pipeline needs is in the `ccc` binary. Additional functionality outside of the core implementation are delivered as plugins:

| Plugin | Adds | Needs |
|---|---|---|
| `server` | [`ccc run`](#ccc-run): the map served to agents over MCP and REST | |
| `edit` | The `edit_*` MCP tools on `ccc run`, so ccc is the only writer in the project | `server` |
| `vis` | The [architecture visualiser](Advanced.md#visualisation) and its edit timeline, at `/vis` on `ccc run` | `server` |
| `agents` | [`ccc pr-summary`](#ccc-pr-summary), [`ccc violations`](#ccc-violations), and the `search` MCP tool on `ccc run` | |
| `replay` | [`ccc replay`](#ccc-replay), [`ccc voice`](#ccc-voice), [`ccc login`](#ccc-login), [`ccc logout`](#ccc-logout), [`ccc whoami`](#ccc-whoami), and replays in the visualiser | `vis` |

Each plugin is a program of its own, `ccc-<plugin>`, with its own version that moves when the plugin changes, not with ccc's. Every ccc release carries a build of each plugin at its latest version. [`ccc add`](#ccc-add) fetches them from the release that `ccc` came from, so each plugin speaks the same protocol as the `ccc` that runs it. Adding a plugin adds what it needs too, so `ccc add replay` also adds `vis` and `server`.

Added plugins are kept in `CCC_PLUGIN_DIR` if it is set. Otherwise they go in `plugins` under ccc's data directory: `$CCC_DATA_DIR/plugins` if that is set, else `~/.local/share/ccc/plugins` on Linux (`$XDG_DATA_HOME/ccc/plugins` when set), `~/Library/Application Support/ccc/plugins` on macOS and `%LOCALAPPDATA%\ccc\plugins` on Windows. A `ccc-<plugin>` program in the same directory as `ccc` is found before an added one. A source build uses this: `cargo build --release` puts every plugin in `target/release` beside `ccc`. `ccc install` copies only `ccc`, so copy the `ccc-*` programs you want next to it, or add them.

---

## ccc install

Copies the running `ccc` binary into a directory on your `PATH`. Linux only; the default directory is `~/.local/bin`.

```sh
ccc install [DIR] [--force]
```

| Option | Default | What it does |
|---|---|---|
| `DIR` / `--dir DIR` | `~/.local/bin` | Directory to install into. Positional or as a flag, not both. |
| `--force` | off | Overwrite a `ccc` already in that directory. |

## ccc add

Adds [plugins](#plugins) from a ccc release, and the plugins they need. By default it uses the release this `ccc` came from. Each file is checked against the size and sha256 that the release's `plugins.json` lists before it is kept, and a plugin already added at the release's version is left as it is.

```sh
ccc add PLUGIN... [--release TAG] [--force]
```

| Option | Default | What it does |
|---|---|---|
| `PLUGIN...` | | One or more plugin names: `server`, `edit`, `vis`, `agents`, `replay`. |
| `--release TAG` | this ccc's release | Add from another release: a tag (`v2.1.0`) or `latest`. |
| `--force` | off | Fetch it again even though that version is already added. |

Set `CCC_PLUGINS_URL` to fetch from a mirror (`https://`) or a local build (`file://`) instead of GitHub. It must hold a `plugins.json` laid out like a release's.

## ccc remove

Takes plugins that `ccc add` added off this machine. It names any added plugin that needs one you removed, which stops working until you add it again. A plugin beside `ccc` is never removed. If one is there, it is still found and `remove` says so.

```sh
ccc remove PLUGIN...
```

## ccc plugins

Lists the plugins found here, each with its version, where it was found (`beside ccc` or `added`), and the commands it adds. Then it lists the plugins not added yet.

```sh
ccc plugins [--available [--release TAG]] [--json]
```

| Option | Default | What it does |
|---|---|---|
| `--available` | off | Also read the release's `plugins.json`. It shows what the release carries and whether each plugin here matches the release's version. |
| `--release TAG` | this ccc's release | The release `--available` reads: a tag or `latest`. Requires `--available`. |
| `--json` | off | Print it as JSON: `dir`, `platform`, `found`, `missing` and (with `--available`) `available`. |

## ccc init

Works out a service map from the tree and writes it to `.ccc/map.json`, then prints one line per service. An existing map is kept, never overwritten. [Generating the map](ServiceMap.md#generating-the-map) explains the rules, and [the service map](ServiceMap.md) explains what to check and add afterwards.

```sh
ccc init [PATH] [--dry-run]
```

| Option | Default | What it does |
|---|---|---|
| `--dry-run` | off | Print every decision and the map they add up to, and write nothing. For each service it gives the patterns, the languages, the manifest it came from, its kind (`service`, `library`, `tool` or `tests`) and why. It also lists what it left out and the `relatives` it suggests. Runs whether or not a map exists, so you can compare a hand-edited map with what detection would write. |

## ccc run

Comes with the `server` plugin: `ccc add server`.

Builds the map in memory and serves it over HTTP to agents and people:

- the MCP endpoint at `/mcp`
- REST endpoints (`/find`, `/references`, `/dependencies`, ...)
- the architecture visualiser at `/vis`, with the `vis` plugin

Each plugin added here gives `ccc run` more:

- `edit` adds the `edit_*` MCP tools;
- `agents` adds `search`, `violations` and `pr_summary`;
- `replay` lets the visualiser play saved replays.

The MCP instructions it gives agents describe only the tools it has. On startup it prints `visualiser: off` with the `ccc add` that would turn it on, and each missing route answers 404 naming the plugin to add.

The map rescans itself as files change. `ccc run` never records or pushes [replays](Advanced.md#replays), and never installs a git hook: recording starts only after `ccc replay enable`, and only in a project whose `.ccc/map.json` has a `replays` key.

```sh
ccc run [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--addr ADDR` | `127.0.0.1` | Address to bind. Think twice before widening it. |
| `--port PORT` | `6767` | Port to listen on. `0` picks a free port and prints it. |
| `--watch-interval SECS` | `2` | Seconds between checks for changed files. `0` turns watching off. |
| `--no-watch` | off | Don't watch files; rescan only on `POST /refresh`. |
| `--no-html` | off | Serve only the agent endpoints, with no visualiser. |
| `--vis` | off | Open the [architecture visualiser](Advanced.md#visualisation) in your browser. Needs the `vis` plugin. Can't be combined with `--no-html`. |
| `--search-mode none\|allow\|block` | `none` | What the `search` MCP tool may reach: `allow` only URLs matching a `--search-url`, `block` everything except them, `none` any https URL. |
| `--search-url PATTERN` | none | A URL pattern (`https://docs.corp/**`) or host pattern (`*.corp.example`) the mode applies to. Repeatable. |
| `--search-endpoint TEMPLATE` | none | A search page `search` sends queries to, with `{query}` where the words go (`https://wiki.corp/search?q={query}`). Repeatable. |

## ccc changes

Reports what the branch changed at function level and what that means for services and tests. Built for pipelines, so it prints JSON by default.

It:

- diffs the branch against its base and maps each changed hunk to the function it falls in
- for each changed function, lists the tests that call it directly, the fixtures a [recorded run](#observed-coverage) saw execute it, and the other services that call it
- lists `services_to_test`: the changed services and every service that calls them, directly or through others, using `.ccc/map.json` and gRPC schemas
- lists changed functions no test calls, calls it couldn't resolve, and changed files that belong to no service
- picks the quickest tests that between them run every changed function a test is known to reach, unit tests first
- always includes the dependency delta and newly added secrets

```sh
ccc changes [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--base REF` | merge-base with `origin/main`, `main`, `origin/master` or `master` (the first that exists) | Ref to diff against. |
| `--service NAME=GLOB` | none | Define or extend a service inline, on top of `.ccc/map.json`. Repeatable. |
| `--worktree` | off | Include uncommitted edits and untracked files. CI wants the committed view; a local run usually wants this. |
| `--format json\|text` | `json` | Output format. |
| `--fail-untested` | off | Exit non-zero when a changed function is `untested`: no test calls it, or calls anything that calls it within 8 calls. An `unattributed` or `uncertain` function doesn't fail it: something reaches it. |
| `--fail-introduced` | off | Exit non-zero when the branch introduces a dependency advisory the base didn't have, or the delta couldn't be checked. |
| `--prompts` | off | Name the agent request behind each change (see [`ccc prompts`](#ccc-prompts)). |
| `--telemetry` | off | Print only what the branch did to the OpenTelemetry metrics the code defines. |
| `--markdown` | off | Print the dependency delta as markdown for an agent. With `--telemetry`, print the telemetry changes instead. |
| `--html FILE` | none | Also write a single-file HTML view of the report. |
| `--session` | off | With `--html`: write the branch as stories that play like a phone's story view, instead of the full report. Each request sent to an agent is one story: what was asked, the plan, each step with the reasons the agent gave and the files it changed, and where it landed. Work the agent carried on with after its conversation was compacted, or after a background task reported back, stays in the story of the request it carries on. Changes no request explains get a story of their own, and the last story lists the services to test and the optimal tests to run. Tap a file to see its first changed lines. Cards play by themselves: tap or use the arrow keys to move, and hold or press Space to pause. Reads agent transcripts, so it implies `--prompts`. The page is one file in runcorp.dev's look. It loads its display font from Google Fonts and falls back to a system font offline. |
| `--optimal` | off | Print only the optimal tests to run (`minimal_tests`, below). As JSON, the `minimal_tests` object. As text, each test as a `#` comment line, then the commands that run exactly them, so the output can be read or piped to `sh`. |
| `--from REPORT.json` | none | With `--html`: render the HTML from a saved JSON report instead of analysing. Needs no git. |

Each changed function carries a `coverage` label, worked out on the same call graph [`ccc insights`](#ccc-insights) triggers tests from:

| `coverage` | Meaning | Also set |
|---|---|---|
| `direct` | A test calls it, itself or through test helpers, or a recorded run saw a fixture run it. | `distance: 0`, `tested_by`, `tested_by_sites` |
| `reachable` | No test calls it, but a test calls a function that calls it, at most 8 calls up. | `distance` (calls between it and the function a test calls), `reached_via` (those functions), `reached_by` (those tests) |
| `unattributed` | Only test code that names no test reaches it: a test file's top level, or a helper no test is seen calling (a fixture its framework injects by name, a suite's method only its runner calls). | `unattributed`: each place, with its `file`, `line` and the `helper` when it is one |
| `uncertain` | The only tests that may reach it make a call that answers to it and to another definition (overloads, `#[cfg]` variants, two methods the receiver can't tell apart), and nothing says which one runs. | `maybe_tested_by` (those tests) |
| `untested` | Nothing within 8 calls up is called by a test, or by test code. | |
| `test` | It is test code. | |

`tested` is true for `direct`, `reachable` and `test`. `unattributed` and `uncertain` are neither tested nor untested: something reaches the function, but nothing shows that a test does. ccc reports them as they are rather than guess, and it never ties a call to a definition by its name alone. The `untested` list (and `counts.untested`) holds only `untested` functions; `counts.reachable`, `counts.unattributed` and `counts.uncertain` count the others.

`tested_by` lists the tests that call the function, themselves or through a test helper (a `tested_by_sites` row names the helper as `via`), up to 25 for reading. `counts.unresolved_test_calls` counts calls in test code that name nothing the map holds with evidence: tests may reach more than the report says. For a command that runs the tests a change reaches, use [`ccc insights`](#ccc-insights).

`minimal_tests` is the quickest set of tests that between them run every `direct` and `reachable` changed function. A test counts for a change the way [`ccc insights`](#ccc-insights) triggers it: it is tied to the function, or to one within 8 calls above it, so every test in the set is also in the trigger list. Each test costs what a [recorded](#observed-coverage) fixture costs: its duration, weighted by its kind (unit 1, contract 2, interop 3, integration 4, smoke 5, load 6). A test no recorded run names takes its kind from its path, the way `ccc probe` reads it, and has no duration, so its kind alone decides: two unit tests win over one integration test that runs the same changes. Of sets that cost the same, the one with fewer tests wins. `tests` lists each test, the one running the most changes first, with its `kind`, `kind_from` (`recorded` or `path`), `duration_ms` when a run recorded one, and the changed functions it `runs`. `functions` counts the changed functions the set runs, `changed` counts every changed function that isn't a test, and `candidates` counts every test tied to the ones it runs. `exact` is false when the search for the quickest set stopped early and a greedy pick took its place: the set then runs everything but isn't proven the quickest. Changed tests, and functions that are `unattributed`, `uncertain` or `untested`, are left out: nothing shows a test runs them. `commands` holds the commands that run exactly the set, one per runner and project, built the way `ccc insights` builds its trigger list's; where no runner selects a test by name, `command` is null and `reason` says why.

A function's decorators and attributes (`@cache`, `#[test]`, `[Fact]`) are part of it, so adding or removing one changes the function it sits on. Its `lines` still start at the definition itself.

The report also lists what the diff did outside the bodies of the functions still standing. For lines the branch took out, ccc reads the file as it was on the base, so a deletion counts against the function that held those lines and not the function next to the gap they left.

| Field | What it lists |
|---|---|
| `deleted_functions` | Functions the base defined and the head no longer does, matched by name and owning type. `lines` are base lines, `owner` is the type a method belonged to, and `test: true` marks a deleted test. A deleted file lists every function it held. |
| `changed_definitions` | Types, and constants that sit in no type or function, whose own lines changed: a field added to a struct, a constant's value. A change inside a method is that method's change, listed in `changed_functions`, not its class's. `removed: true` marks one the head no longer defines; its `lines` are base lines. |
| `module_code` | Changed lines that belong to no definition: imports, module-level statements and configuration. Blank lines are left out. `removed: true` marks lines taken out with nothing put in their place; their `lines` are base lines. |

`counts.deleted_functions`, `counts.changed_definitions` and `counts.module_code` count each list.

The report's schema is `ccc-changes/3`. Version 2 counted any call from test code as a test's: a call at a test file's top level, or from a helper, read as tested. Where nothing else tied a call to a definition, it fell back to the name alone, and a call that several definitions answer to was tied to one of them. Version 1 had no `coverage` label, its `untested` included functions that tests reach through their callers, and it had none of the three lists above.

Dotfiles and anything under a dot-directory (`.env`, `.github/`, `.ccc/`, `web/.eslintrc.js`) are never part of a change. They don't appear in the changed files, the dependency delta, the telemetry changes or `--prompts`. The one exception is secrets: the scan for newly added secrets, like the pre-push hook, still reads dotfiles, because `.env` is exactly where a credential gets added.

Test code is never checked for tests. That covers test files by their language's convention (`*_test.go`, `test_*.py`, `conftest.py`, `tests.rs`, `*.spec.ts`, `ChargeTest.java`, a `tests/`, `e2e/` or `Billing.Tests/` directory), a Rust `mod tests`, and functions named the way a runner collects them (`TestCharge`, `test_charge`). A changed test is labelled `test`, reads as `tested` with an empty `tested_by`, and never appears in `untested`.

Only a test a runner selects counts as one:

- a function its language marks: `#[test]`, `[Fact]`, a gtest `TEST`, a zig `test` block
- one its runner collects by convention: Go's `TestX`, `FuzzX`, `ExampleX` and `BenchmarkX` in a `_test.go` file (not `TestMain`), pytest's `test*` functions and methods in `test*.py` and `*_test.py`, a C `test_x` in test code
- a callback registered by title: `it("charges", ...)`, a catch2 `TEST_CASE`, named at the line that registers it

Every other function in test code is a helper. What a helper reaches is credited to the tests that call it.

## ccc insights

Runs the whole analysis once and prints it as JSON. The output covers:

- the shape of the call graph: hot paths, the deepest call chains, call cycles
- `test_triggers`: the tests the branch's changes put at risk, found through the call graph, with a runnable command per language under `test_triggers.commands`
- `test_triggers.observed`: when the project has [observed coverage](#observed-coverage) records, the fixtures a recorded run saw execute the changed functions, as a safe set and a cheapest one
- `test_targets`: where a missing test would cost the most, and which kind to write
- lints

It is the same data `ccc run` serves at `/insights.json`.

A changed test reruns itself, triggers no other test and is never a gap: it is what runs, not something a test covers. A changed helper reruns the tests that call it, and an edit inside a test registered by title (`it("charges", ...)`) reruns that test. With observed coverage, a changed fixture is rerun itself and pulls in no others.

`test_triggers.run` holds only the tests evidence ties to the change: a call the test makes, itself or through helpers, resolves to a changed function or a caller of one, or a recorded run saw it run one. Each row has its `distance`, what it `covers`, its strongest `evidence` and a `reason`. `changed` and `helpers` say when the test itself, or a helper it calls, changed. What the evidence can't settle is listed, not run:

| Field | What it lists |
|---|---|
| `uncertain` | Tests whose call may reach the change, or another definition answering to the same name. |
| `unattributed` | Test code that reaches the change but names no test: a test file's top level, a helper no test is seen calling. |
| `unmapped` | Changes the call graph doesn't follow: changed types and constants, code outside any function or test, deleted functions, and changed files the map doesn't read. |

`complete` is `true` only when all three are empty. Then running `run` covers every change ccc can see; otherwise only the full suite is sure to.

`test_triggers.commands` holds one command per project, each runnable from the root as it is:

- pytest node ids (`tests/test_api.py::TestRefund::test_full`), run in the directory holding the project's pytest configuration
- `go test` per package, in its module (`go -C`), with benchmarks under `-bench`
- `cargo test` on the crate
- the package's own runner on its test files: the one its `test` script names, else the one it installs (jest, vitest, mocha, playwright, `node --test`, `bun test`)
- `dotnet test` on the project, by fully qualified name
- `ctest` by registered name, and `zig test` and `odin test`

Every argument is shell-quoted and every name escaped for its runner. Where no runner selects a test by name, `command` is `null` and `reason` says why. That covers C, a package that names several runners, and a recorded test whose file this repository doesn't hold.

```sh
ccc insights [PATH] [--base REF]
```

| Option | Default | What it does |
|---|---|---|
| `--base REF` | same as `ccc changes` | Ref the test-trigger diff runs against. |

### Observed coverage

The call graph can't see a test that reaches code through another service, a framework or dynamic dispatch. A recorded test run can. Give ccc the records of a run and `changes`, `insights`, the `test_triggers` tool and the VS Code hints use them beside the call graph. A project without records gets the same output as before.

Records are read from all of these:

- `observed` in `.ccc/map.json`: a list of files, directories or URLs. A private URL takes its token from an environment variable: `{"from": "https://ci.example.com/artifacts/observed.jsonl", "auth": "env:CI_TOKEN"}`.
- `--observed SRC`, repeatable, on any command.
- `.ccc/observed/`, when neither of the above names anything. Keep it out of git.

A directory is read for its `*.jsonl` and `*.json` files. A URL is fetched at most once every ten minutes.

Each line of a record file is one JSON object, `ccc-observed/1`: one fixture, as one service saw it. Spread over lines here for reading:

```json
{"schema": "ccc-observed/1",
 "fixture": {"name": "test_partial_refund", "kind": "contract", "file": "tests/api/test_refunds.py", "language": "python"},
 "run": "nightly-4812",
 "service": {"name": "billing", "commit": "3f2a9c1e"},
 "duration_ms": 1840,
 "files": [{"path": "internal/billing/fee.go", "functions": [{"name": "(*Server).ApplyFee", "line": 88, "calls": 3}]}]}
```

- `fixture.name` is what the test runner selects it by. `kind` is `unit`, `contract`, `interop`, `integration`, `smoke` or `load`.
- `fixture.file` is found the way `files[].path` is. When the map holds that file, the fixture is the test the source shows there, so the two are one test in every list. It takes the map's language, and its line and class: the test registered under its title (`it("charges")`), else the one test function of its name. A name several definitions in the file share, such as one method name in two classes, pins none of them. Its pytest command then runs the whole file.
- A fixture with no `file`, or a file this repository doesn't hold, still counts as coverage. That covers another repository's test, and one removed since the recording. Its `commands` entry is `null`, with a `reason` naming the file.
- `files[].path` is relative to the repository root. An absolute path is matched by its tail, so a CI checkout's paths work. A relative path the map doesn't hold belongs to another repository, and is counted as unmatched.
- A function is matched by name, then by owner, then by the nearest line, so a recording keeps matching after the code moves. A probe that sees lines rather than functions can send `"lines": [[start, end], ...]` instead. Those are used only while the file is unchanged since `service.commit`.
- `calls` is how many times the fixture ran the function in that process. It is optional. A function listed without it still counts as run, just without a count. The counts from every service in one `run` are added together. When a fixture appears in several runs, ccc keeps its highest total, so a rerun doesn't double it.

With records:

- A function a fixture ran counts as tested. The fixture is listed first among the tests that cover it, with evidence `observed`.
- `test_triggers.observed` lists the fixtures that ran the branch's changed functions, two ways, each with its own run commands:
  - `safe`, the default: every fixture that ran a changed function.
  - `minimal`: the cheapest fixtures that still run each changed function once. A fixture costs its recorded duration, weighted by kind: unit 1, contract 2, interop 3, integration 4, smoke 5, load 6. The set is the cheapest possible unless `exact` is `false`.
- Each chosen fixture lists the changed functions it ran under `ran`, with the `calls` the records gave each one. A tested-by row with evidence `observed` carries `calls` too. The `test_triggers` tool prints them as `Checksum ×2`, and the VS Code hover says how many times the run saw each test execute the function. The counts don't change which fixtures are chosen.
- `test_triggers.observed.unobserved` lists the changed functions no fixture ran. The static `run` list is all there is for those.
- The static `run` list stays as it was. A test written since the recording exists only in the source.

Agents get the same from the `test_triggers` tool. `select: "minimal"` asks for the cheaper set.

[`ccc probe`](#ccc-probe) produces records. What they change on the example projects is in [Instrumentation.md](Instrumentation.md).

## ccc probe

Writes a copy of the project with ccc's runtime probes in. One run of your suites in the copy records which tests executed which functions, across every service and language the tests reach. Those records are what [observed coverage](#observed-coverage) reads. The project itself is never changed.

```sh
ccc probe go . --out /tmp/probed                                    # one language
ccc probe go,python . --out /tmp/probed                             # several, into one copy
ccc probe rust services/billing --out /tmp/billing --kind 'tests/e2e/**=smoke'
```

In the copy:

- Every function the map holds counts its runs, under the name and owner the map gives it.
- Every test names itself a fixture: Go `TestXxx`, Rust `#[test]` and its kin, pytest tests and unittest methods, `it` and `test` callbacks, and gtest, Catch2, doctest and Boost.Test macros.
- Servers, clients and work handed to other threads carry the fixture, between processes as a W3C `baggage` header or gRPC metadata.
- The runtime goes in `.ccc-probe/`, or in `node_modules/ccc-probe` for TypeScript, and the build files that need to find it are edited.

Probes go in on the line they belong to, so the copy keeps every line number. Python is the exception, for a function that opens with a block statement. [Instrumentation.md](Instrumentation.md#instrumenting-a-project) lists what each language covers.

The probes record nothing until `CCC_OBSERVED_DIR` names a directory. `CCC_SERVICE` names the process in its records, `CCC_RUN` names the run, and `CCC_COMMIT` overrides the commit the copy was made from.

| Option | Default | What it does |
|---|---|---|
| `LANG` | required | `go`, `rust`, `cpp` (or `c++`), `typescript` (or `ts`) or `python` (or `py`). Comma-separate several to probe them into one copy. |
| `PATH` | `.` | The project, or the part of it, to instrument. |
| `--out DIR` | required | Where the copy goes. |
| `--kind GLOB=KIND` | from the path | The fixture kind of the tests a glob matches: `unit`, `contract`, `interop`, `integration`, `smoke` or `load`. Repeatable, and the first match wins. Without one, the kind comes from the test file's name, then its directories, innermost first. |
| `--root DIR` | the nearest `.ccc` or `.git` above `PATH` | The directory record paths are relative to. Records match the map only when this is the directory ccc runs in. |
| `--force` | off | Write into an `--out` that already holds files. |
| `--format FMT` | `text` | `json` prints the report as one object. |

## ccc deps

Reports what the branch did to the dependency tree: which packages entered, left or changed version, and any advisory that came with them.

```sh
ccc deps [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--base REF` | same as `ccc changes` | Ref to diff against. |
| `--worktree` | off | Include uncommitted edits and untracked files. |
| `--format json\|text` | `json` | Output format. |
| `--markdown` | off | Print the delta as markdown for an agent. |
| `--fail-introduced` | off | Exit non-zero when the branch introduces an advisory the base didn't have, or the delta couldn't be checked. |

## ccc audit

Resolves the exact versions in your lockfiles and checks them against the OSV advisory database. It exits non-zero when a runtime dependency has an advisory, so CI can gate on it.

```sh
ccc audit [PATH] [--offline] [--dev] [--format text|json]
```

| Option | Default | What it does |
|---|---|---|
| `--offline` | off | Resolve only. Never contact the advisory database. |
| `--dev` | off | Let advisories on dev- and build-only dependencies fail the run too. |
| `--format text\|json` | `text` | Output format. |

## ccc sast

Scans this project's own source for security risks, such as:

- credentials committed to source
- certificate checks turned off
- commands or SQL statements built from a value
- broken hashes

Only a high-severity finding fails the run, so a low-severity one (a checksum using a weak hash, say) doesn't break CI.

```sh
ccc sast [PATH] [--include-tests] [--min-severity LEVEL] [--format text|json]
```

| Option | Default | What it does |
|---|---|---|
| `--include-tests` | off | Scan test files too. They usually hold fixtures, not leaks. |
| `--min-severity low\|medium\|high` | `low` | Hide findings below this level in the text output. JSON always carries every finding. |
| `--format text\|json` | `text` | Output format. |

## ccc prompts

Links each change on the branch to the Claude Code or Copilot request that produced it, using the agents' local transcripts.

```sh
ccc prompts [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--base REF` | same as `ccc changes` | Ref to diff against. |
| `--worktree` | off | Include uncommitted edits and untracked files. |
| `--agent claude\|copilot` | both | Read only this agent's transcripts. |
| `--session ID` | all | Only this session. |
| `--model NAME` | none | The session's model name, as the caller reports it. Requires `--session`. |
| `--since DAYS` | all | Only requests from the last `DAYS` days. |
| `--record` | off | Append the collected requests to `.ccc/prompts.jsonl`. |
| `--format json\|text` | `json` | Output format. |

## ccc pr-summary

Comes with the `agents` plugin: `ccc add agents`.

Prints markdown for a pull request description. It uses the same attribution as `ccc prompts`, written as prose a reviewer can read from start to finish.

```sh
ccc pr-summary [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--base REF` | same as `ccc changes` | Ref to diff against. |
| `--worktree` | off | Include uncommitted edits and untracked files. |
| `--agent claude\|copilot` | both | Read only this agent's transcripts. |
| `--session ID` | all | Only this session. |
| `--model NAME` | none | The session's model name. Requires `--session`. |
| `--since DAYS` | all | Only requests from the last `DAYS` days. |

## ccc violations

Comes with the `agents` plugin: `ccc add agents`.

Reads the agents' transcripts for this project (Claude Code, subagents included) and reports every tool call that broke ccc's rules.

| Rule | What it catches | Use instead |
|---|---|---|
| `writes-outside-ccc` | Edit/Write tools, `sed -i`, `perl -i`, `>`/`>>`, `tee`, `cp`/`mv`/`rm` or `git apply` on project files | ccc's `edit_*` tools |
| `shell-exploration` | Grep/Glob, or `grep`, `rg`, `find`, `ls` on the project, or a `cat` of a glob such as `src/*.rs`. Reading a named file, with Read or the shell, doesn't count. | `index`, `find`, `references`, `file` |
| `web-outside-search` | WebFetch, WebSearch, another MCP server's fetch or browser tool, or `curl`/`wget` to anywhere but this machine | `search` |
| `blocked-url` | URLs the `search` tool refused | nothing: your rules refuse them |

```sh
ccc violations [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--since DAYS` | all | Only calls from the last `DAYS` days. |
| `--session ID` | all | Only this session. |
| `--rule RULE` | every rule | Only this rule. Repeatable. |
| `--format text\|json` | `text` | Output format. |
| `--fail` | off | Exit non-zero when any violation is found, for a CI or pre-push gate. |

Copilot's chat log keeps no record of tool calls, so only Claude Code sessions are checked. A path or URL held in a shell variable can't be checked, and requests to this machine (ccc's own server) don't count as web access.

## ccc replay

Comes with the `replay` plugin, as do `ccc voice`, `ccc login`, `ccc logout` and `ccc whoami`: `ccc add replay`.

Manages replays: the story of what agents did on a branch, kept under `refs/ccc/replay/<branch>`. They sit beside your branches, never in them, so a merge can't carry one into the default branch. Recording is opt-in per repository, and only a project whose `.ccc/map.json` has a `replays` key records at all. [Developers And Agents](Advanced.md#replays) covers how replays are kept private.

### ccc replay enable

Turns recording on for this repository. From then on, in a project whose `.ccc/map.json` has a `replays` key, agent sessions are saved as replays and pushed with their branches. Without the key nothing is recorded, and `ccc replay status` says so. Anything that looks like a secret is removed first, and nothing goes to a remote anyone can read unless `.ccc/map.json` allows it.

```sh
ccc replay enable [PATH]
```

### ccc replay disable

Turns recording off. Replays already saved stay where they are.

```sh
ccc replay disable [PATH]
```

### ccc replay status

Shows whether recording is on, and who could read a pushed replay.

```sh
ccc replay status [PATH] [--json]
```

| Option | Default | What it does |
|---|---|---|
| `--json` | off | Print the status as JSON. |

### ccc replay save

Saves the branch's new steps to its replay ref and pushes it beside the branch. The pre-push hook runs this for you; run it yourself to save without pushing the branch.

```sh
ccc replay save [PATH] [OPTIONS]
```

| Option | Default | What it does |
|---|---|---|
| `--branch NAME` | the checked-out branch | Branch to save. |
| `--remote NAME` | the branch's upstream remote, else `origin` | Where to push it. |
| `--no-push` | off | Write the ref locally and push nothing. |
| `--default-branch` | off | Save a replay for the default branch too, which normally keeps none. |
| `--quiet` | off | Print nothing when nothing was saved. |

### ccc replay install

Installs the pre-push hook. It checks each push for secrets, and saves the replay when recording is on. `ccc replay enable` installs it too.

```sh
ccc replay install [PATH]
```

## ccc voice

Manages the narration voice the visualiser reads replays aloud with. It is downloaded once and shared by every `ccc` on the machine. The visualiser downloads it the first time it needs it if you haven't already.

```sh
ccc voice status      # downloaded or not, and where it is kept
ccc voice download    # download it now
ccc voice remove      # remove it, and every line it has read, from this machine
```

## ccc login

Signs in to runccc, the key service team-encrypted replays go through. It prints a code; approve it in your browser.

```sh
ccc login [PATH] [--json]
```

| Option | Default | What it does |
|---|---|---|
| `PATH` | `.` | The repository whose `.ccc/map.json` names the key service. runccc's own is used when it names none. |
| `--json` | off | Print the code and the result as JSON lines, for the VS Code extension to read. |

## ccc logout

Signs out of runccc on this machine: the token is revoked, and the keys it fetched are forgotten.

```sh
ccc logout [PATH]
```

## ccc whoami

Shows who is signed in to runccc, their teams, and the project this repository's replays are encrypted to. It exits non-zero when it can't find out who is signed in.

```sh
ccc whoami [PATH]
```

## ccc scan

Parses the project and reports what the map holds. The map is always built in memory. `--dir` also writes it as markdown, for tools that read a map from disk instead of over MCP.

```sh
ccc scan [PATH] [--dir[=DIR]] [--tokens] [--encoding NAME]
```

| Option | Default | What it does |
|---|---|---|
| `--dir[=DIR]` | not written | Write the markdown map. A bare `--dir` writes to `PATH/.ccc`, and `--dir=DIR` writes to `DIR`, relative to `PATH`. The `=` is required. |
| `--tokens` | off | Also write the token stream (see [`ccc tokenize`](#ccc-tokenize)). Requires `--dir`. |
| `--encoding NAME` | `o200k_base` | The vocabulary `--tokens` encodes with. `cl100k_base` is also supported. |

## ccc tokenize

Builds the map and encodes it as a pre-encoded token stream, `tokens.bin` plus a `tokens.json` index, for models that share an OpenAI tiktoken vocabulary. The token IDs are approximate and not for Anthropic models: give Claude the markdown map or the MCP server instead.

```sh
ccc tokenize [PATH] [--dir DIR] [--encoding NAME]
```

| Option | Default | What it does |
|---|---|---|
| `--dir DIR` | `.ccc` | Where to write the stream, relative to `PATH`. |
| `--encoding NAME` | `o200k_base` | The tiktoken vocabulary. `cl100k_base` is also supported. |

---

One command is hidden from `--help`: `ccc hook pre-push` is what the git hook runs, not something to call by hand. It comes with the `replay` plugin. Without it, the hook lets the push through and says to add it.
