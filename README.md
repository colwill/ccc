<p align="center" style="width:100%"><a href="https://github.com/colwill/ccc" target="_blank"><img src="ccc.png" alt="Code Change Capture Logo"></a></p>

[![Release Code Change Capture](https://github.com/colwill/ccc/actions/workflows/ccc-release.yaml/badge.svg)](https://github.com/colwill/ccc/actions/workflows/ccc-release.yaml)


# Code Change Capture (`ccc`)

The `ccc` static analyser maps your project into memory in under half a second. 
It supports C99, C++20 (except modules), C#, Rust, Go, Python, Zig, Odin, TypeScript, JavaScript and Protobuf.

Before you commit, it shows everything a change touches: the functions, tests and services it reaches, the contracts between services, dependencies and vulnerabilities. 

It can also name every test your change is covered by, across all of your suites. Record one run of them with ccc's probes in, and ccc follows every test (unit, contract, interop, integration, smoke or load) through every function called: in its own process and in every service called over HTTP or gRPC.

Whether written in Go, Rust, C++, TypeScript, Python, each process records what it ran for each test, and ccc joins those records into one per test. For any change, ccc then lists every test that ran the changed code, and the cheapest set of them that still runs all of it, with the commands to run them.

This aims to help teams make changes faster, improve the developer experience and eliminate the long wait times for CI and CT.

## Know which tests ran your code, in every language

Each language's coverage tool sees only its own language and merges a whole run into one report. Run a Python suite against a Go service and you get a Go report and a Python report, with nothing linking a Python test to the Go functions it made run. When a Go function changes, nothing tells you which tests reach it, so CI runs them all.

ccc closes that gap: one recorded run ties every test to every function it ran, in every service and language. For a change, ccc then names the tests that ran the changed functions, instead of every suite that might reach them.

[How can we calculate every single covered call in a project?](docs/Instrumentation.md#how-can-we-calculate-every-single-covered-call-in-a-project) explains how, and compares ccc with per-language coverage tools.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/colwill/ccc/main/install.sh | bash
```

Or build it from source:

```sh
cargo build --release && ./target/release/ccc install
```

`ccc` alone does the analysis a pipeline needs. Serving the map to agents, ccc's edit tools, the visualiser, transcript reports and replays are plugins, each versioned and released with every ccc release:

```sh
ccc add server edit vis   # `ccc run`, the edit tools, the visualiser
ccc add agents replay     # PR summaries and rule violations; replays of agent sessions
ccc plugins               # what is added here
```

[Plugins](docs/CLI.md#plugins) lists what each one adds.

## Choose how to use it

### 1. CLI

Run ccc from a terminal or a pipeline. Serve the map to your agents, see what a branch changed, and gate CI on tests, dependencies and security findings.

**[CLI.md](docs/CLI.md)** has one section per command: the command, its options, and what it is for.

**[ServiceMap.md](docs/ServiceMap.md)** explains `.ccc/map.json`: how to describe the services in a monorepo, how to check ccc sees them correctly, and how CI uses it to pick the services and tests a change needs.

### 2. Runtime Instrumentation for CI/CD

Record one run of your test suites with ccc's probes in, on your default branch nightly or on every merge. ccc then knows which tests actually ran which functions, across every service and language they passed through, so for any change CI runs only the tests that ran the changed code. [Know which tests ran your code](#know-which-tests-ran-your-code-in-every-language) explains the problem it solves.

**[Instrumentation.md](docs/Instrumentation.md)** covers how ccc calculates every covered call, how tests and services are instrumented, and how to record in CI.

### 3. Developers & Agents

Watch and review the work. Explore the project in the architecture visualiser, get hints in VS Code, and replay how an agent made a change.

**[Developers & Agents](docs/Advanced.md)** has one section each for the visualiser, IDEs and replays.
