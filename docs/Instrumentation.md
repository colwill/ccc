# Runtime Instrumentation

ccc's map is static: it links a test to the code the test calls. A test that reaches code another way is invisible to it, for example over HTTP to another service, through a framework, or through a table of handlers. A change in one service then leaves you running every suite that might touch it.

Runtime instrumentation fills that gap. Record one run of your suites with ccc's probes in, and ccc knows which tests actually executed which functions, across every service and language the tests passed through. For any change, it picks the tests that ran the changed code.

- [How can we calculate every single covered call in a project?](#how-can-we-calculate-every-single-covered-call-in-a-project)
- [How it works](#how-it-works)
- [Instrumenting a project](#instrumenting-a-project)
- [Recording in CI](#recording-in-ci)
- [What is built and what isn't yet](#what-is-built-and-what-isnt-yet)

---

## How can we calculate every single covered call in a project?

To name every test a change is covered by, you need every function each test ran: in the test's own process, and in every service it called, whatever language each one is written in.

Every language has its own coverage tool, such as `go test -cover`, coverage.py, JaCoCo, c8 or llvm-cov, and each one sees only its own language. A real project's tests rarely stay in one. A monorepo might have Go services, a Python suite of integration, contract and load tests, and TypeScript tools that call both.

Run that Python suite against a Go service built with `go build -cover` and you get two reports from two tools. One covers the Go code that ran, the other the Python code, and each is merged over the whole run. Neither says which Python test made which Go function run, or whether that test was a unit, contract or load test. So when a Go function changes, nothing tells you which Python tests reach it, and CI runs them all.

ccc records that link. Its probes go into a build-time copy of your project, so your source never changes:

1. **Each test is a fixture** with a kind: unit, contract, interop, integration, smoke or load.
2. **The fixture's identity travels with the test.** Every HTTP and gRPC request the test makes carries it, through every service the request reaches, whatever language each service is written in.
3. **Every process records what ran for it:** each function, and how many times.
4. **ccc joins the records** from every process into one per test, tied to its map of your code.

[How it works](#how-it-works) has the detail of each step.

So one recorded run can tell you that `test_upload_throughput`, a Python load test, ran `Checksum` in the Go storage service 600 times. For any change, ccc then picks two sets of tests, each with the command that runs it:

- **safe:** every test that ran the changed code.
- **minimal:** the cheapest tests that still run every changed function at least once. Cost is each test's recorded duration, weighted by its kind from unit (1×) to load (6×).

| | Per-language coverage tools | ccc |
|---|---|---|
| One report covers | One language | Go, Rust, C++, TypeScript and Python together |
| A test that calls another service | Appears only in that service's report, with no link back to the test | Followed over HTTP and gRPC, and tied to the test |
| What it records as run | Lines, merged over the whole run by default | Functions, per test, with call counts |
| The kind of test | Not recorded | Unit, contract, interop, integration, smoke or load |
| Choosing tests for a change | Not provided | `safe` and `minimal` sets, with run commands |

The probes carry the fixture over HTTP and gRPC today, and message queues are planned. [Instrumenting a project](#instrumenting-a-project) shows how to record a run and lists the limits.

---

## How it works

1. **Each test is a fixture.** A fixture has the name the test runner selects it by, a kind (`unit`, `contract`, `interop`, `integration`, `smoke` or `load`), its file and its language.
2. **Its identity travels with its requests.** Every request a fixture makes carries a W3C `baggage` header, `ccc.fixture=…,ccc.file=…,ccc.lang=…,ccc.kind=…`, and each service passes it on to the services it calls.
3. **Services record what ran for it.** Each function counts, on entry, one run for the fixture behind the current request.
4. **The records are `ccc-observed/1` files.** Each line covers one fixture in one process: the fixture, how long it took, and the functions it ran, by file, name and line, with how many times each ran. [CLI.md](CLI.md#observed-coverage) has the format.
5. **ccc reads them** from `observed` in `.ccc/map.json`, from `--observed`, or from `.ccc/observed/`. It ties each recorded function to its own map by file, name and owner, so a recording still matches after the code has moved.
6. **ccc selects.** In `ccc insights` and the `test_triggers` MCP tool, `test_triggers.observed` lists the safe and minimal sets, each with its run commands. `ccc changes` and the VS Code hints count a function a fixture ran as tested, with evidence `observed`. Each of these shows how many times the fixture ran the function.

`minimal` promises that the changed code runs, not that every regression is caught. It prefers cheap tests: cost is the recorded duration weighted by kind, from unit 1 up to load 6. When a change matters enough, run `safe`.

The call counts don't change which tests are selected. They show how hard each test works the changed code, as in `Checksum ×2` beside a test ccc selects, and in the VS Code hover. A regression that only appears under repetition, such as a slowdown, a leak or a race, is far more likely to show in a test that runs the code hundreds of times than in one that runs it twice.

## Instrumenting a project

`ccc probe` writes an instrumented copy of the project. The source in the repository never changes.

```sh
ccc probe go,python . --out /tmp/probed
cd /tmp/probed
export CCC_OBSERVED_DIR=$PWD/observed
go test ./... && pytest
```

[CLI.md](CLI.md#ccc-probe) has every option. In the Go copy, for example:

```diff
-package storage
+package storage; import cccprobe "ccc.invalid/probe"
-func (s *Store) Put(id string, data []byte, checksum string) error {
+func (s *Store) Put(id string, data []byte, checksum string) error { cccprobe.Hit("services/storage/storage.go", "Store.Put", 39);
-func TestPutGetChunk(t *testing.T) {
+func TestPutGetChunk(t *testing.T) { cccprobe.Test(t, "services/storage/storage_test.go", "unit");
-		srv := &http.Server{Handler: h, ReadHeaderTimeout: 5 * time.Second}
+		srv := &http.Server{Handler: cccprobe.Handler(h), ReadHeaderTimeout: 5 * time.Second}
```

The probes are inserted as text, on the line they belong to, so every comment stays where it was and every line keeps its number. Each function is named the way ccc's own map names it, so the records match the map exactly.

What goes into the copy, by language:

| Language | Counts its runs | Names itself a fixture | Takes the fixture in | Sends the fixture out | Hands it to other threads |
|---|---|---|---|---|---|
| Go | every function and method except `init` | `TestXxx(t *testing.T)`, with its subtests | `net/http` servers (`http.Server`, `ListenAndServe`, `Serve`, `httptest`), gRPC servers | `http.DefaultClient` (`http.Get`, `http.Post`), `http.Client` literals with or without a transport, gRPC dials | goroutines, through the goroutine that started them (Go 1.21+) |
| Rust | every function except `const fn` | `#[test]`, `#[tokio::test]`, `#[rstest]`, `#[test_case]` and the like | axum 0.7+ and tonic 0.12+ through a tower layer, actix-web through `wrap_fn` | reqwest `.send()`, `tonic::Request::new` | `tokio::spawn`, `spawn_blocking`, `std::thread::spawn` |
| C++ | every function except `constexpr` | gtest `TEST`, `TEST_F`, `TEST_P`, Catch2 and doctest `TEST_CASE`, `SCENARIO`, Boost.Test | cpp-httplib routes, grpc++ servers | cpp-httplib clients, `grpc::CreateChannel` | `std::thread`, `std::jthread`, `std::async` |
| TypeScript | every function, method and arrow bound to a name | `it`, `test` and `specify` callbacks, under jest, vitest, mocha and `node --test` | Node `http` and `https` servers (express, fastify, koa and the rest), grpc-js servers | `http` and `https` requests (axios, got, node-fetch), `fetch`, grpc-js clients | every async continuation, through `AsyncLocalStorage` |
| Python | every function and method | pytest tests, unittest methods | WSGI (Flask, Django, wsgiref), ASGI (Starlette, FastAPI, Django), `http.server`, grpcio | `http.client` (urllib, requests, urllib3), httpx, aiohttp, grpcio | threads and `ThreadPoolExecutor` |

How each runtime reaches the build:

- **Go:** a module, `ccc.invalid/probe`, in `.ccc-probe/go`. Each probed `go.mod` requires it and replaces it with that directory, and so do `go.work` and `vendor/` where there are any. A module that requires gRPC also gets `internal/cccprobegrpc`.
- **Rust:** a crate, `ccc_probe`, in `.ccc-probe/rust`, added to each probed package as a path dependency, with its `tower` feature on where axum or tonic is used. It needs Rust 1.70. A `--locked` build needs its lock file updated first.
- **C++:** a header in `.ccc-probe/cpp`, included by relative path with a `#line` after it. No build file changes. It needs C++17.
- **TypeScript:** a package in the copy's `node_modules/ccc-probe`, imported by every probed file. The copy's `node_modules` links each installed package back to the original.
- **Python:** a module in `.ccc-probe/python` that every probed file finds by itself. It registers with pytest as the test files load, so nothing needs installing.

A test's kind comes from its file name, then its directories, innermost first: `contract`, `interop`, `integration` (or `e2e`, `it`, `acceptance`, `functional`), `smoke`, and `load` (or `perf`, `stress`, `bench`). A Rust crate's `tests/` directory, beside its `src/`, is `integration`; a `tests` module under `src/` stays `unit`. Everything else is `unit`. `--kind 'qa/**=smoke'` overrides it.

Every probe stays off unless `CCC_OBSERVED_DIR` names a directory, so the copy runs unchanged otherwise. `CCC_SERVICE` names the process in its records, `CCC_RUN` names the run (`local` by default), and `CCC_COMMIT` overrides the commit the copy was made from.

A test's record is written when the test ends. A service writes what its fixtures ran every two seconds, and again when it exits.

**Limits:**
- Only functions the map names are counted. Function literals and anonymous lambdas aren't.
- Work that no test, request or parent claims goes to the process's one running test, and to nobody when two or more run at once. Run tests serially, for example with `--test-threads=1`, to attribute everything.
- A Rust async test on a multi-threaded runtime is followed only when the tests run serially.
- A grpc++ server binds the fixture on the thread that receives each call, so synchronous services are followed and callback services aren't. Its interceptor replaces any set on the builder before it.
- In a project that also has `.c` files, `.h` files stay unprobed, because a C source might include them.
- Go's `http.DefaultTransport` is left as it is, because code that asserts it is an `*http.Transport` panics on anything else (k8s.io/apimachinery does so as it loads). A client that a dependency builds on it sends no fixture, and neither does one made with `new(http.Client)`.
- A function with syntax the parser cannot read gets no probe, and `ccc probe` lists it. `--strict` fails the run instead.
- A Python function that opens with a block statement gets its count on a line of its own, so the lines after it shift in the copy. The records still carry each function's original line.
- JavaScript files aren't probed, only TypeScript.

## Recording in CI

On the default branch, nightly or on every merge:

1. `ccc probe <languages> . --out $WORK` makes the instrumented copy.
2. Build and run every suite in `$WORK` with `CCC_OBSERVED_DIR` set. Start each service the suites call from the copy too, with `CCC_SERVICE` naming it.
3. Stop the services cleanly, or give them two seconds to write what they ran.
4. `cat $CCC_OBSERVED_DIR/*.jsonl > observed.jsonl`, and publish the file as a build artifact.

Then point ccc at it:

```json
"observed": [{ "from": "https://ci.example.com/artifacts/observed.jsonl", "auth": "env:CI_TOKEN" }]
```

ccc fetches a URL at most once every ten minutes. Records are matched by function name, so they stay useful as the code moves. A function written since the recording has no record yet. It's listed under `unobserved`, and the static call-graph list covers it until the next recording.

## Functionality

**Available Now**
- The `ccc-observed/1` format and the reader.
- Observed evidence in `ccc changes`, `test_triggers` and the VS Code hints.
- The safe and minimal selections, with run commands.
- How many times each test ran each changed function.
- `ccc probe`, for Go, Rust, C++, TypeScript and Python, carrying the fixture over HTTP and gRPC.

**Should be available in 2.0.0**
- JavaScript files.
- Carrying the fixture through message queues.
- Line-level precision for `safe`.
- Drift reports that say when a test stops reaching what it used to.
