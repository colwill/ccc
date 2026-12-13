# The service map: `.ccc/map.json`

`.ccc/map.json` tells ccc which files make up which service, and how services depend on each other where the code can't descibe or define it clearly. 

The map.json is used by:

- `ccc changes`
- `ccc insights`
- `test_triggers` tool
- the visualiser's container view
- the VS Code cross-service hints

Without one, ccc treats the whole project as one service named `.`. 

Function-level changes, test coverage and test triggers still work, but `services_to_test` is always `["."]` and there are no edges between services. 
The map is what lets CI call tests that cover the changes to services.

- [Where it lives](#where-it-lives)
- [Generating the map](#generating-the-map)
- [The keys](#the-keys): [`services`](#services), [`relatives`](#relatives), [`contracts`](#contracts), [`observed`](#observed), [`replays`](#replays)
- [How `services_to_test` is worked out](#how-services_to_test-is-worked-out)
- [Checking your map](#checking-your-map)
- [Walkthrough: a monorepo of Go services](#walkthrough-a-monorepo-of-go-services)
- [In CI](#in-ci)

## Where it lives

- It's `.ccc/map.json` in the root you point ccc at (`ccc changes [PATH]`, default `.`). For a monorepo that is the repository root, with one map naming every service in it.
- Every path in the map, and every path ccc reports, is relative to that root. ccc diffs with `git diff --relative`, so a run on a subdirectory sees only that subtree's changes and reads that subtree's own `.ccc/map.json`. Only a run at the root can follow a change in one service to the services that depend on it.
- Commit it, and don't regenerate it in CI. `ccc init` writes the first version from the tree (see [Generating the map](#generating-the-map)). After that it's yours to maintain: a map rebuilt on every run would change under the people who checked it, and would drop the `relatives` they added.
- When a project appears that no service covers, `ccc changes` reports its manifest under `uncovered_projects` (an `uncovered:` line in text output). Until then, that project's changes put nothing under test.
- Keys this version doesn't know are ignored, so a map written for a newer ccc still loads.
- Coming from 1.x: rename `.ccc/surf.json` to `.ccc/map.json`, and the `deps` key to `relatives`. 2.0 reads neither old spelling. A `surf.json` on its own reads as no map at all, and a leftover `deps` key is ignored like any other unknown key, so its edges drop out of `services_to_test` without an error.

## Generating the map

`ccc init` works the map out from the tree. Run `ccc init --dry-run` first: it prints every decision and the map they add up to, and writes nothing.

1. **Projects come from manifests.** A directory is a project when its manifest declares one: `go.mod`, `Cargo.toml` with a `[package]`, `package.json` without `workspaces`, `pyproject.toml`, `setup.py`, `setup.cfg`, `requirements.txt`, `Pipfile`, `pom.xml` (other than a `pom` aggregator), `build.gradle` or `*.csproj`. Each project below the root becomes a service covering its directory. A project inside another is cut out of its parent's patterns, so no file belongs to two services. Manifests under `testdata/` or `fixtures/` are test data and are skipped.
2. **Workspace files only tie projects together.** These are `go.work`, `pnpm-workspace.yaml`, `lerna.json`, `nx.json`, `turbo.json`, `rush.json`, `settings.gradle`, a `Cargo.toml` `[workspace]` and a `package.json` with `workspaces`. None becomes a service. Each one is evidence that the repository holds several projects.
3. **Code at the root level is split along directories of projects.** This covers code that no project below the root holds:
   - Each child of `services/`, `apps/`, `pkg/`, `packages/`, `libs/`, `cmd/`, `crates/`, `tools/` and similar directories becomes a service.
   - A test suite such as `e2e/` and a tools directory such as `scripts/` each become a service.
   - `src/`, `lib/`, `internal/`, `tests/` and loose files at the root are the root project's own code.
   - Any other top-level directory gets a service of its own when the repository holds several projects, when no manifest sits at the root, or when its language differs from the root project's. Otherwise it joins the root project.
4. **One project or several.** A workspace file, or two or more manifests below the root, makes `high` confidence of several projects. A directory of projects, or deploy files (a `Dockerfile`, a `Procfile`) in two or more directories, makes `medium`. With neither, the repository is one project (`low`).
5. **Names come from the manifest.** A service takes the last segment of the name its manifest declares: `example.com/shop/services/billing/v2` gives `billing`, and `@acme/web` gives `web`. A project without a declared name takes its directory's name. When two projects want the same name, each takes its path instead (`apps-admin`, `apps-shop`).
6. **Each service gets a kind.** The kind is printed with the service and isn't written to the map:
   - `service`: it has a Dockerfile, a compose file builds it, its manifest describes a server, or it sits under `services/` or `apps/`.
   - `tool`: a program that nothing deploys, or anything under `tools/` or `scripts/`.
   - `tests`: a test suite.
   - `library`: everything else.
7. **`relatives` are suggested, never written.** Docker compose shows calls the code can't: a service's `depends_on`, its `links`, and addresses in its `environment` (`API_URL=http://api:8000`). `ccc init` prints each pair it finds between two services, with the compose line that suggests it. Add the ones that are real yourself.

Treat the result as a starting point to check. [Checking your map](#checking-your-map) shows how.

## The keys

Every key is optional.

```json
{
  "services": {
    "billing": ["services/billing"],
    "gateway": ["services/gateway", "cmd/gateway/**"]
  },
  "relatives": {
    "gateway": ["billing"]
  },
  "contracts": ["../protos/**/*.proto"],
  "observed": [".ccc/observed/"],
  "exclude": ["scripts", "**/*.gen.go"],
  "replays": { "encrypt": { "project": "prj_..." } }
}
```

| Key | Shape | What it's for |
|---|---|---|
| `services` | name → list of path patterns | Which files belong to which service. |
| `relatives` | name → list of service names | Dependencies the code can't show: HTTP, queues, end-to-end suites. |
| `contracts` | list of paths or globs | `.proto` schemas kept outside the project. |
| `observed` | list of sources | Where recorded test runs are read from. |
| `exclude` | list of path patterns | Files ccc leaves out, even when git tracks them. |
| `replays` | object | Whether agent replays are recorded, and what they may do. |

### `services`

Each service is a name and a list of patterns. A file belongs to every service that has a pattern matching its path.

| Pattern | Matches |
|---|---|
| `services/billing` | the file or directory `services/billing` and everything under it. A pattern without `*`, `?`, `[` or `{` is a path prefix, and a trailing `/` makes no difference. |
| `services/billing/**` | everything under `services/billing` |
| `services/*/main.go` | `main.go` one level down. `*` never crosses a `/`; `**` does. |
| `cmd/{gateway,edge}/**` | everything under either directory. `{a,b}` and `[abc]` work as in shell globs. |

- Patterns match paths relative to the root, with `/` separators on every OS.
- A file can belong to more than one service. Shared code listed under two services puts both under test when it changes.
- A changed file no pattern matches is listed in `unassigned_files`. Its functions are still reported, with `services: []`, but it can't put any service under test.
- Name services the way your CI names their test jobs. `services_to_test` is a list of these names, so a CI matrix can use it as it is.
- A service name also counts as evidence: a call qualified by a service's name (`billing.Charge` with a service called `billing`) is tied to that service. Naming a service after its package or directory helps ccc resolve calls into it.
- `ccc changes --service NAME=GLOB`, repeatable, adds a pattern to a service, or creates the service, for one run, on top of the map.

### `relatives`

`"gateway": ["billing"]` declares that `gateway` depends on `billing`: a change in `billing` puts `gateway` under test.

Only declare what the code can't show. ccc finds calls between services in the code, and gRPC calls through `.proto` schemas, by itself. It can't see a dependency carried by a URL, a queue or topic name, a shared database, or a test suite that drives a service from outside, like an end-to-end suite talking HTTP to a gateway.

- Declaring an edge never replaces the analysis. Each edge in the report carries `declared` and `detected` separately. `declared: true, detected: false` (`declared, no calls found` in text output) is the normal shape for an HTTP or queue dependency.
- Every name in `relatives`, on either side, must be a service in `services`. Otherwise the run stops:

  ```
  ccc: error: map.json relatives mention unknown service 'payments' (known: billing, e2e, gateway, inventory, money)
  ```

### `contracts`

`.proto` schemas the project uses but doesn't hold: a shared schema repository checked out beside it, or vendored schemas git ignores. Schemas inside the project are read with the rest of the code and need no entry.

Each entry is a file, a directory (every `.proto` under it) or a glob. A relative entry resolves against the root and may leave it: `../protos/**/*.proto`. Ignore files aren't consulted, so naming a vendored directory is enough.

With the schemas, ccc ties each rpc to its handlers and its callers through the generated stubs, in every language. The caller's service depends on each handler's service, and both depend on the service that holds the schema, so a changed `.proto` puts every service built from it under test.

### `observed`

Where recorded test runs (`ccc-observed/1` records) are read from: files, directories or URLs. A private URL takes its token from an environment variable:

```json
"observed": [
  ".ccc/observed/",
  {"from": "https://ci.example.com/artifacts/observed.jsonl", "auth": "env:CI_TOKEN"}
]
```

[Observed coverage](CLI.md#observed-coverage) covers the record format and what records change.

### `exclude`

Paths ccc leaves out of the map and every report built on it, even when git tracks them: release scripts, generated code, a demo app. Patterns read as [`services`](#services) patterns do, so `scripts` is the directory and everything under it, and `**/*.gen.go` is every generated Go file.

- An excluded file isn't mapped, so `find`, `references` and the rest never answer from it. `ccc scan` lists each one under what it skipped, as `excluded by .ccc/map.json`.
- A change to an excluded file isn't a change `ccc changes` counts: it's not in `changed_files`, its functions aren't changed or deleted, and it puts no service under test. Metrics defined in it aren't read either.
- The credential and dependency checks still read excluded files. A secret or a vulnerable lockfile is one wherever it sits.
- Dotfiles and dot directories (`.scripts`, `.github`) are already left out, so they need no entry.

### `replays`

Replays are recorded only in a project whose map has this key: without it nothing is recorded, whoever ran `ccc replay enable`. `"replays": {}` turns recording on with every default below.

| Key | Default | What it does |
|---|---|---|
| `encrypt.project` | none | Seals every replay to a [runccc](https://teams.runccc.dev) project's key, so only its team can open one. It's an id, not a secret. |
| `encrypt.service` | runccc's own | The key service's address. `RUNCCC_URL` overrides it. |
| `allow_public_remote` | `false` | Pushes replays to a remote anyone can read. Replays carry prompts and code: read [the warning](Advanced.md#proceed-with-caution---this-will-publish-your-agent-conversations-andor-transcriptions) first. |

These live in the map, not in one machine's settings, so every teammate's ccc follows the same rule. See [Replays](Advanced.md#replays).

## How `services_to_test` is worked out

1. **Changed files to services.** Each file the branch changed is matched against `services`.
2. **Edges between services.** ccc resolves every call and type reference that crosses from one service into another, and makes an edge only when it has evidence for it:

   | `via` | The evidence |
   |---|---|
   | `receiver-type` | the receiver's type, declared or inferred, defines the method or inherits it from a trait or base class |
   | `rpc` | a `.proto` rpc ties the caller to its handler |
   | `qualifier` | the qualifier names the target's package, module, type or service (`money.Round`) |
   | `project` | the qualifier or import names a project a manifest declares: `module` in `go.mod`, `[package] name` in `Cargo.toml`, `name` in `package.json` |
   | `import` | the file imports the name from the target |
   | `type-reference` | the code uses a type only the target defines |
   | `name-only` | untyped languages only: exactly one other service defines the name |

   `relatives` then adds the declared edges.
3. **Impact.** `services_to_test` is the changed services plus every service that depends on one of them, directly or through others. Each one appears in `impact` with a `reason` (`changed` or `dependency`) and a `path`: the shortest chain from a changed service.

A call that crosses services with no evidence, or with evidence for more than one target, doesn't become an edge. Neither does a call whose only target the caller couldn't name: a Rust crate its own crate isn't built against (its `[dependencies]` and theirs, plus `[dev-dependencies]` for test code), a function the other crate doesn't make `pub`, or test-only code. It's listed in `unresolved_calls` with its `reason` (`no-evidence`, `ambiguous` or `unreachable`) and its `candidates`. A call through an interface or trait that declares no method of its own to run, such as a Go interface or Go's `error`, is listed as `dispatch`, with the services that hold an implementation as its `candidates`. The value decides which implementation runs, so the call doesn't become an edge. A dependency ccc didn't find is a service that should be tested and won't be, so read `unresolved_calls` when you set up a map.

An import that names a file or directory in the project outranks everything above except the receiver's type. ccc follows three kinds: a Go import path under a `module` a `go.mod` in the project declares, a relative import in TypeScript or JavaScript (`./store`, `../billing/store`), and a relative import in Python (`from .store import get`, `from . import store`). The call is tied to the service that owns what the import lands on. If that is the caller's own service, it makes no edge even when another service defines the same name. A Go import outside every module (the standard library or a dependency) is external and makes no edge either.

Other evidence is looser: a package name, a module path segment, a type name. When two services each define a same-named package or type, that evidence can point at both of them. ccc then makes the edge rather than drop it, because an extra edge runs more tests and a missing one runs fewer. Two cases remain:

- **Same-named types.** A type is matched by its bare name. If `billing` and `inventory` each define a `Store` type, a `Store` in a `billing` signature also gives a `billing -> inventory` edge, via `type-reference`.
- **Imports ccc doesn't follow to a file.** These include Rust `crate::` and `super::` paths, absolute Python imports and non-relative JavaScript paths (aliases, workspace packages). For these, ccc falls back to matching names, which can link two same-named packages.

## Checking your map

At the root, on a branch that changes something (add `--worktree` to count uncommitted edits too):

```sh
ccc changes --base main --format text
```

1. **No `unassigned:` line.** Every changed file belongs to a service. If one doesn't, add a pattern for it, or leave it out on purpose (docs, tooling).
2. **An `edge:` line for every dependency you know of.** A missing edge is a service that won't be tested when it should be. If the call is in the code, look for it among the `unresolved:` lines. If it goes over HTTP or a queue, declare it in `relatives`.
3. **No edge you can't explain.** Each edge names its evidence (`Round via qualifier`). An unexpected one usually means two services share a pattern, or a type or package name that no import pins down (see [How `services_to_test` is worked out](#how-services_to_test-is-worked-out)).
4. **The `test:` line is what you would run by hand.** Change a shared library on a scratch branch and check that every consumer appears.
5. **No `uncovered:` line.** Each one is a manifest below the root that no service covers: a project whose changes test nothing. Give it a service. `ccc init --dry-run` shows the one detection would give it.

The visualiser (`ccc run --vis`) draws the same services and edges, and the `services` tool gives an agent the same answer.

## Walkthrough: a monorepo of Go services

A shop with three services, a shared library and an end-to-end suite:

```
shop/
├── go.mod                   module example.com/shop
├── .ccc/map.json
├── pkg/money/               package money: rounding, used by billing and gateway
├── services/billing/        package billing
├── services/gateway/        package gateway: calls billing over HTTP
├── services/inventory/      package inventory
└── e2e/                     drives the gateway over HTTP
```

`ccc init` writes the `services` below from this layout. `services/` and `pkg/` are directories of projects, so each child gets a service, and `e2e/` is a test suite with a service of its own. The root `go.mod` is left out, because all of its code belongs to those services. The `relatives` are yours to add: dependencies the code can't show.

```json
{
  "services": {
    "money":     ["pkg/money"],
    "billing":   ["services/billing"],
    "gateway":   ["services/gateway"],
    "inventory": ["services/inventory"],
    "e2e":       ["e2e"]
  },
  "relatives": {
    "gateway": ["billing"],
    "e2e":     ["gateway"]
  }
}
```

- **One service per deployable**, named by its directory. A bare path takes in everything under it.
- **The shared library is a service.** A change to `pkg/money` then reaches everything that calls into it. Left out, its changes are `unassigned` and put nothing under test.
- **`gateway → billing` is declared** because it's an HTTP call: the gateway's code holds a URL, not a call into billing's package.
- **`e2e → gateway` is declared** because the suite drives the gateway from outside.
- **`inventory` depends on nothing here**, so a change elsewhere never puts it under test.

A branch that changes `money.Round`:

```
$ ccc changes --base main --format text
changes: 5 service(s), base main (d2b473c4b..711e71a13)
changed: 1 file(s), 1 function(s)
edge: billing -> money [detected] (Round via qualifier)
edge: e2e -> gateway [declared, no calls found]
edge: gateway -> billing [declared, no calls found]
edge: gateway -> money [detected] (Round via qualifier)
test: billing, e2e, gateway, money
covered: pkg/money/money.go::Round L4-6 (tested by: TestRound)
dependencies: unchanged against main
```

`billing` and `gateway` call `money.Round`, which ccc found in the code. `e2e` follows through the declared chain; in the JSON report its `impact` entry is `{"service": "e2e", "reason": "dependency", "path": ["money", "gateway", "e2e"]}`. `inventory` is not listed.

### Go specifics

- **One module or several, the map is the same.** With a single `go.mod` at the root, an import such as `example.com/shop/pkg/money` is tied to a service through its path and the package it declares. With one `go.mod` per service, ccc also reads each `module` line. Both layouts give the edges above.
- **Imports tell same-named packages apart.** A Go call names its package (`store.Get`). ccc reads the file's import of that package, matches the path against the `module` lines of the project's `go.mod` files, and ties the call to the service that owns the package's directory. So two services that each have an `internal/store` with a `Get` stay apart, and `http.Get` beside a service's own `Get` is external rather than ambiguous. The package name alone is used only when the import doesn't reach a module, for example in a file outside every `go.mod`.
- **Run the commands from the root.** `ccc insights` prints one command per Go package under `test_triggers.commands`, since a test's name is unique only within its package. Each runs in the package's own module, through `go -C` when that module is below the root:

  ```
  go test -run '^(TestRound)$' ./pkg/money
  go -C services/billing test -run '^(TestCharge)$' .
  go -C services/gateway test -run '^(TestCheckoutRounds)$' .
  ```

  So they run as they are with a single root `go.mod`, one per service, or a `go.work`. A test file outside every module gets a `null` command and the reason.

## In CI

What every CI setup needs:

- **Full history.** ccc diffs against the merge-base of the branch and its base, and a shallow clone has no merge-base. On GitHub Actions, check out with `fetch-depth: 0`.
- **The base ref.** Pass `--base origin/<target branch>`. Without it ccc uses the first of `origin/main`, `main`, `origin/master` and `master` that exists.
- **The committed view.** Leave `--worktree` off.
- **The committed map.** Don't run `ccc init` in CI. To fail a build when a new project has no service yet, check `jq -e '(.uncovered_projects // []) | length == 0'` on the `ccc changes` report.

Then pick how fine-grained the selection should be:

| You want | Run | Read |
|---|---|---|
| the services to test | `ccc changes --base origin/main` | `.services_to_test`, and `.impact` for why |
| the tests to run, and a command for them | `ccc insights --base origin/main` | `.test_triggers.run`, `.test_triggers.commands` |
| to fail on changed code no test reaches | `ccc changes --base origin/main --fail-untested` | the exit code |

`ccc changes` labels how each changed function is covered. `ccc insights` follows the call graph out from the change, so `test_triggers.run` also holds tests that reach it through other functions, each with its `distance` and `reason`. When `test_triggers.complete` is `false`, a test may reach the change that `run` leaves out, or something changed that nothing traces. Run everything then. When the selection is 80% or more of the whole suite, `test_triggers.full_suite_advised` is `true`: run everything instead.

One test job per affected service, on GitHub Actions:

```yaml
on: pull_request

jobs:
  changes:
    runs-on: ubuntu-latest
    outputs:
      services: ${{ steps.ccc.outputs.services }}
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0        # ccc diffs against the merge-base
      - name: Install ccc
        run: curl -fsSL https://raw.githubusercontent.com/colwill/ccc/main/install.sh | bash
      - id: ccc
        run: |
          report="$(ccc changes --base "origin/${{ github.base_ref }}")"
          echo "services=$(jq -c '.services_to_test' <<<"$report")" >> "$GITHUB_OUTPUT"

  test:
    needs: changes
    if: needs.changes.outputs.services != '[]'
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        service: ${{ fromJSON(needs.changes.outputs.services) }}
    steps:
      - uses: actions/checkout@v4
      - run: make test-${{ matrix.service }}   # your entrypoint for one service's suite
```

Only the triggered Go tests, in one job:

```sh
ccc insights --base "origin/$BASE" > insights.json
# the whole suite unless the selection is known to cover the change, and every Go test in it has a command
if jq -e '.test_triggers | .full_suite_advised or (.complete | not)
          or any(.commands[]; .language == "go" and .command == null)' insights.json >/dev/null; then
  go test $(go list -m -f '{{.Dir}}/...')   # every module; `./...` fails at a go.work root
else
  jq -r '.test_triggers.commands[] | select(.language == "go") | .command' insights.json | sh -e
fi
```

[`.github/workflows/ccc-changes.yaml`](../.github/workflows/ccc-changes.yaml) in this repository is a complete workflow: it adds the report to the job summary and a gate on untested changes.
