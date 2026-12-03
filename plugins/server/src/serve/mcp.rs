use super::*;

// what a read tool's `why` asks for
const WHY_DOC: &str = "why you are looking, in one terse line (`find where the retry is set`) - shown on the visualiser's timeline so a person watching follows your reasoning (optional)";
// the plugins whose tools this server lists after its own, in this order
pub(super) const EXTENSIONS: &[&str] = &["edit", "agents"];

pub(super) fn mcp_tools(state: &RwLock<MapState>) -> Value {
    let tool = |name: &str, desc: &str, props: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": desc,
            "inputSchema": {
                "type": "object",
                "properties": props,
                "required": required,
            },
        })
    };
    let mut tools = vec![
        tool(
            "index",
            "START HERE in an unfamiliar project: what it contains, which directories carry the weight, where to look next. Use instead of `ls -R`, `find . -name '*.rs'` or `tree`. Every file the map holds is named, in path order, one row each - nothing is ever collapsed into a directory summary, so a row always tells you where something actually is. Most projects come back whole; the answer is capped at about a thousand lines, and past that the rest waits behind `offset` (or narrow with `path` instead of paging). The header totals always describe the whole filtered set, not the page. Where a project has module roots the rows carry two more columns: `mods`, the submodules a file declares, and `exp`, the names it re-exports - so a Rust `lib.rs` or `mod.rs`, which defines nothing and reads as zero in every other column, is visible as the module graph and public surface it is. Then drill: `path` for the files under one directory, `offset` for the next page of rows.",
            json!({
                "path": {"type": "string", "description": "limit to one subtree, e.g. `src/api` (optional)"},
                "limit": {"type": "integer", "description": "rows per page (default: as many as fit the ~1000-line ceiling, usually the whole project)"},
                "offset": {"type": "integer", "description": "rows to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "find",
            "USE INSTEAD OF `grep -rn <name>` whenever you know part of a name but not where it lives: is there a function like parse_config, what types end in Error, which files pull in clap. Substring match (case-insensitive) over functions, constants, type definitions (struct/enum/trait/class/interface/alias), notes, call and use sites, and import statements. Returns file:line with return types and doc summaries - no matches inside comments or strings, so nothing to filter by hand. A qualified query (`serde_json::to_string`, `client.charge`) matches sites under that qualifier; a trailing separator (`clap::`) lists everything under it. Zero hits names the kinds it searched and the nearest indexed names, so a miss tells you the symbol is absent rather than that your pattern was wrong.",
            json!({
                "query": {"type": "string", "description": "substring to search for; qualified form (a::b / a.b) searches call, use and import sites; trailing `::` lists a whole qualifier"},
                "kind": {"type": "string", "enum": ["any", "func", "const", "type", "note", "call", "import"], "description": "filter by symbol kind (default any)"},
                "why": {"type": "string", "description": WHY_DOC},
            }),
            &["query"],
        ),
        tool(
            "references",
            "CALL THIS BEFORE renaming a symbol, changing a signature, or deleting anything that looks unused - it answers what calls this, who imports it, and is this dead. Use instead of `grep -rn 'foo('`, which misses imports and type-only uses while inventing hits in comments. Definitions, call sites, constructions (a struct literal, a `new`), qualified value usages (enum variants, consts: `Encoding::O200kBase`) and import bindings of an exact name. Type definitions, constructions and imports are covered, so a struct that is only ever built, or used only through its type, or a crate pulled in for a derive, is still found. Qualified names (`serde_json::to_string`, `client.charge`, `Encoding::parse`) narrow by file, owning type and import module, and definitions that merely share the bare name are listed separately rather than passed off as the symbol. Re-exports are followed, so a crate-facade path (`mycrate::thing`, from a `pub use` in lib.rs) resolves to the definition in the module it actually lives in, and any symbol a module root republishes is reported under `published as` - renaming one is a breaking change even when every call site is local. Each hit carries its enclosing caller and test context, so production callers are distinguishable from test ones at a glance. An rpc declared in a `.proto` schema (looked up by any spelling - `CreateInvoice`, `create_invoice`, `Billing.CreateInvoice`, `acme.billing.v1.Billing/CreateInvoice`) also lists its handlers and its callers through generated stubs in every language, each with the evidence that tied it. A miss is an answer, not an error - it names the kinds searched, the nearest indexed names, and whether the qualifier is a declared dependency.",
            json!({
                "symbol": {"type": "string", "description": "exact symbol name, optionally qualified (a::b or a.b)"},
                "why": {"type": "string", "description": WHY_DOC},
            }),
            &["symbol"],
        ),
        tool(
            "dependencies",
            "ANSWERS what breaks if I change this file, what this module pulls in, and whether a declared package is actually used anywhere. Use instead of opening files to read their import blocks. File-level edges resolved from imports and calls (type-only imports included), plus the external packages declared in the manifests (Cargo.toml, package.json, go.mod, requirements.txt). Call edges require the site to name the target module or use an imported symbol; name-only matches are excluded and listed in excluded_symbols, so an edge here is evidence rather than a guess. Without arguments: the whole graph plus declared dependencies; with `file`: what it depends on and what depends on it.",
            json!({
                "file": {"type": "string", "description": "relative path (optional)"},
                "why": {"type": "string", "description": WHY_DOC},
            }),
            &[],
        ),
        tool(
            "vulnerabilities",
            "ANSWERS whether anything this project depends on has a known vulnerability, and which of them actually reach production. Use instead of reading a manifest and guessing. Resolves the exact transitive closure from lockfiles (Cargo.lock, package-lock.json, go.sum, pinned requirements.txt) rather than the loose ranges a manifest declares - `anyhow = \"1\"` names no version an advisory range can be matched against, and most advisories land on packages nothing declared. The resolved set is checked against the OSV advisory database, which covers crates.io, npm, Go and PyPI. Each finding carries the severity, the first fixed version, and whether the package is `direct` (a manifest names it) or `transitive`, `runtime` or `dev` - a dev-only advisory never ships. Findings are ordered runtime first, then worst first. The advisory database is consulted over the network; when it cannot be reached the resolved dependency set is still returned and the reason is reported, never fatal. Pass offline=true to resolve dependencies without any network call.",
            json!({
                "offline": {"type": "boolean", "description": "resolve dependencies only; never consult the advisory database (default false)"},
                "dev": {"type": "boolean", "description": "include dev/build-only findings (default true; set false for only what ships)"},
            }),
            &[],
        ),
        tool(
            "deps",
            "ANSWERS what this branch did to the dependency tree: which packages entered it, which left, which moved version, and whether that introduced an advisory that was not there before. Use instead of reading a lockfile diff, which is thousands of lines of hashes with the answer buried in it. It does NOT answer what this project depends on or what is currently vulnerable - that is `vulnerabilities`, which never looks at git. Both sides of the branch are resolved out of committed trees through the same lockfile parsers, so the answer does not change with whatever is on disk. Each change carries the versions on both sides, whether the package is `direct` (a manifest names it) or transitive, whether it ships or is dev-only, and the manifest lines it can be edited at - a transitive bump points at the direct dependency whose line a person can actually change. `promoted`/`demoted` mean a manifest started or stopped naming it at the same version; `now-ships`/`no-longer-ships` mean it crossed between the dev and runtime closures, which is when a dev-only advisory starts to matter. Version direction is reported only where the ecosystem orders versions unambiguously; a Go pseudo-version or an npm prerelease tag reads as `versions-changed` rather than a guessed direction. Only the versions that exist on exactly one side are checked against the OSV advisory database; when it cannot be reached the change set is still complete and the reason is reported, never fatal. A branch that touched no manifest or lockfile answers in one line without reading anything.",
            json!({
                "base": {"type": "string", "description": "git ref to diff against (default: merge-base with origin/main, main, origin/master or master - first that exists)"},
            }),
            &[],
        ),
        tool(
            "security",
            "ANSWERS what in this project's own code is a security risk - credentials committed to source, certificate checks turned off, a command line or an SQL statement built from a value, a broken hash, predictable randomness. Use instead of grepping for `password` or `eval`. Rules match real literal and call nodes in the same tree-sitter parse the map is built from, so a finding cannot come from a comment, from prose, or from the word `password` inside a sentence - which is exactly what a text search gets wrong. Each finding carries the rule, a CWE, the severity, the enclosing function, and the text it actually matched; secret values are redacted to a prefix and a length. Test scopes are skipped by default because a credential in a fixture is usually a fixture - an inline `mod tests` counts, not just a test path. These are syntax-level rules with no data flow and no type information behind them: read the evidence and confirm in the source before acting on one, and treat a clean result as nothing matched rather than as proof of safety.",
            json!({
                "min_severity": {"type": "string", "enum": ["high", "medium", "low"], "description": "only findings at or above this severity (default low, i.e. everything)"},
                "rule": {"type": "string", "description": "only findings from this rule (see the rules section of any result)"},
                "include_tests": {"type": "boolean", "description": "also scan test scopes, where a credential is usually a fixture (default false)"},
            }),
            &[],
        ),
        tool(
            "file",
            "ANSWERS what is in this file - the submodules it declares, its imports (`pub` marks a re-export), every constant and function with its return type and doc summary, plus notes - for a fraction of the tokens reading it would cost. Use it to decide whether a file is worth opening at all, and on a module root (lib.rs, mod.rs, __init__.py) to read the module graph and published API of everything around it. NOT for editing: this is a map, not the code, so open the real source before you change a line. Pass structured=true for definition spans and the intra-file call graph instead of the rendered markdown.",
            json!({
                "path": {"type": "string", "description": "relative path, cache name, or unique path suffix"},
                "structured": {"type": "boolean", "description": "return spans and the intra-file call graph instead of the rendered markdown (default false)"},
                "why": {"type": "string", "description": WHY_DOC},
            }),
            &["path"],
        ),
        tool(
            "notes",
            "ANSWERS what is left to do or known-broken in this project. Use instead of grepping for TODO and FIXME. All marker comments (TODO/FIXME/XXX/HACK/BUG/NOTE/SAFETY) with their file, line and enclosing function, optionally filtered to one marker.",
            json!({"marker": {"type": "string", "description": "e.g. TODO (optional)"}}),
            &[],
        ),
        tool("refresh", "RESCANS the tree into memory. `edit_apply` and `edit_revert` already do this before they answer; call it after a change made outside ccc - a branch switch, a person editing - when the next answer cannot wait the three seconds the watcher takes to notice.", json!({}), &[]),

        // analysis tools - each pages one pass computed once per map generation and base - a filtered prompts reads transcripts instead
        tool(
            "changes",
            "ANSWERS what have I changed on this branch, at function granularity rather than line granularity. Use instead of reading `git diff` by hand when you want to know which functions moved and what they touch. Diffed against a base ref: changed functions with the tests that name them, which services need testing, service edges, and the calls the resolver refused to attribute. Includes uncommitted edits and untracked files by default. This is the change set `test_triggers` refers to.",
            json!({
                "base": {"type": "string", "description": "git ref to diff against (default: merge-base with origin/main, main, origin/master or master - first that exists)"},
                "limit": {"type": "integer", "description": "changed functions per page (default 40, max 500)"},
                "offset": {"type": "integer", "description": "changed functions to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "prompts",
            "ANSWERS why a change was made, not just what changed: which request sent to claude or copilot produced it. Use when a hunk needs explaining - before reverting something that looks stray, when reviewing work another session did, or to recover the intent behind code you are about to change. Reads the records those agents already keep on this machine: claude's session transcripts, which link a prompt to the exact `Edit`/`Write` it produced, and copilot's chat log, which carries the prompt and its timing. Every attribution names its evidence: `content-match` means the text that request wrote is still in the file inside a changed hunk, `tool-edit` means the request named the file, `temporal` means only its timing places it there - the rung that covers edits made through the shell. A changed file no request explains is listed as unattributed rather than credited to whichever prompt was nearest, so `unattributed` is the honest answer for hand-written code. When asking about your OWN session's changes rather than the whole project's recent history, pass `session` (and, for a plain answer instead of a mixed one, `agent`): claude code's is the `sessionId` on your own transcript records, also the filename stem of `~/.claude/projects/<project>/<session>.jsonl`; copilot's is its own chat session id. Add `model` (e.g. `claude-sonnet-5`, `gpt-6`) to self-report the model answering now - it only fills turns of that session whose own transcript does not already name one, which today means every copilot turn.",
            json!({
                "base": {"type": "string", "description": "git ref to diff against (default: merge-base with origin/main, main, origin/master or master - first that exists)"},
                "session": {"type": "string", "description": "restrict to exactly one conversation: the calling agent's own session id, self-reported"},
                "agent": {"type": "string", "enum": ["claude", "copilot"], "description": "restrict to one agent's records; pass your own identity alongside `session`"},
                "model": {"type": "string", "description": "self-reported model name for the calling session. Only takes effect together with `session`, and only fills turns that don't already carry one"},
                "limit": {"type": "integer", "description": "attributed files per page (default 25, max 500)"},
                "offset": {"type": "integer", "description": "attributed files to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "test_triggers",
            "CALL BEFORE RUNNING ANY TEST SUITE, and again after editing: it answers which tests your changes actually put at risk, so you run those instead of everything, and which changes no test covers at all. Tests are matched to changed functions through the call graph, so a change deep in the stack still surfaces the tests above it; `distance` is how many call hops away each sits. Returns a runnable command per language. Where the project has records of a test run (`ccc-observed/1`), it also lists the fixtures that run saw execute the change - across services and languages the call graph cannot follow - as the `safe` set (every one of them, the default) or the `minimal` one (the cheapest that still runs each changed function).",
            json!({
                "base": {"type": "string", "description": "git ref to diff against (default: merge-base with origin/main, main, origin/master or master - first that exists)"},
                "select": {"type": "string", "enum": ["safe", "minimal"], "description": "which observed fixtures to list: `safe` every one that ran the change (default), `minimal` the cheapest that still runs each changed function"},
                "limit": {"type": "integer", "description": "triggered tests and gaps per page (default 25, max 500)"},
                "offset": {"type": "integer", "description": "triggered tests and gaps to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "test_targets",
            "ANSWERS where should I add a test, and what kind. Functions ranked by how much a missing test would cost, each with the kind the measurements justify (smoke-test, integration-test, contract-test, perf-test, load-test), the reasoning behind that choice, and language-specific advice. Ranked by complexity, call depth, loop depth, call sites, cross-service callers, and whether anything names the function today.",
            json!({
                "kind": {"type": "string", "enum": ["smoke-test", "integration-test", "contract-test", "perf-test", "load-test"], "description": "only targets recommending this kind"},
                "limit": {"type": "integer", "description": "targets per page (default 15, max 500)"},
                "offset": {"type": "integer", "description": "targets to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "lints",
            "ANSWERS what looks risky in this code before you review or refactor it. Syntax-level findings: leaked resources, unrollable loops, inline candidates, deep nesting and similar. Every finding cites the measurement it came from, and every rule ships its own limits - there is no type or data-flow information behind these, so read the evidence and confirm in the source before acting on one.",
            json!({
                "rule": {"type": "string", "description": "only findings from this rule (see the rules section of any result)"},
                "limit": {"type": "integer", "description": "findings per page (default 40, max 500)"},
                "offset": {"type": "integer", "description": "findings to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "hot",
            "ANSWERS what is central to this codebase and where to start reading. Call-graph shape: the most-called functions, the widest fan-outs, the most complex, the deepest call chains, and recursion cycles. Static, not sampled: it ranks by call-graph shape - how many sites reach a function, how complex it is, how deep it sits - which is what the source says is hot, as opposed to what an execution trace would.",
            json!({
                "view": {"type": "string", "enum": ["most_called", "widest", "most_complex", "deepest_chains", "cycles"], "description": "one view (default: all five)"},
                "limit": {"type": "integer", "description": "rows per view (default 15, max 500)"},
                "offset": {"type": "integer", "description": "rows to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "services",
            "ANSWERS how the parts of this system talk to each other, and which code carries each hop. The service map and the call edges between services, with the call sites behind them. Services come from `.ccc/map.json` when present, top-level directories otherwise. An edge is `declared` if the config lists it, `detected` if calls were resolved across it - both are reported, since a declared HTTP or queue link resolves no calls by design. An rpc a `.proto` schema declares joins its callers to its handlers across languages.",
            json!({
                "service": {"type": "string", "description": "drill into one service: its definition plus every edge touching it"},
                "limit": {"type": "integer", "description": "edges per page (default 25, max 500)"},
                "offset": {"type": "integer", "description": "edges to skip (default 0)"},
            }),
            &[],
        ),
    ];
    // every one of this server's own only reads - a client can ask before a plugin's that write
    for t in &mut tools {
        t["annotations"] = json!({"readOnlyHint": true});
    }
    // and each added plugin's, marked by the plugin - one that is not added here lists none
    let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
    for name in EXTENSIONS {
        if let Ok(v) = ext.call(name, "tools", json!({})) {
            tools.extend(v["tools"].as_array().into_iter().flatten().cloned());
        }
    }
    json!({ "tools": tools })
}

pub(super) fn mcp_initialize(state: &RwLock<MapState>, params: &Value) -> Value {
    let asked = params
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .unwrap_or(MCP_LATEST);
    let version = if MCP_VERSIONS.contains(&asked) {
        asked
    } else {
        MCP_LATEST
    };
    let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}, "resources": {}},
        "serverInfo": {
            "name": "ccc",
            "title": "Code Change Capture",
            "version": ccc_plugin::host_version(env!("CARGO_PKG_VERSION")),
        },
        "instructions": instructions(ext.has("edit"), ext.has("agents")),
    })
}

const SEARCHING: &str = "SEARCHING - always start here. For any question about where something is \
    defined, called, imported or changed in this project, call a ccc tool before \
    reaching for grep or opening files. Hits carry file, line, enclosing caller \
    and qualifier with no textual false positives, and qualified names \
    (`serde_json::to_string`, `Encoding::O200kBase`) resolve directly. \
    Definitions, call sites, usages, imports and re-exports are all indexed, so \
    no hits is evidence of absence rather than a gap in coverage - a miss names \
    the kinds it searched and the nearest indexed names. The one exception is \
    code a `ccc:skip` comment withdrew: it is unindexed, not absent, so a miss \
    also searches it as text and lists what it finds there, marked as not \
    indexed - read those lines before concluding anything. A module root (Rust \
    `lib.rs`/`mod.rs`, a package `__init__.py`) defines nothing and is not \
    empty: it is read as the module graph and published surface it declares, and \
    a crate-facade path resolves through the `pub use` behind it. Use text \
    search only for non-symbol text: string literals, config, prose in \
    comments.";

// with the edit plugin: ccc writes every change
const EDITING: &str = "EDITING - ccc is the only writer in this project. Do not change files here \
    with your own tools: no Edit, Write, MultiEdit, NotebookEdit or apply_patch, no \
    `sed -i`, no `>` or `tee` redirection, no script that writes a file. Every change \
    goes through the `edit_*` tools, which keep each write inside the project root \
    (no `..`, no symlinks, never `.git`), check every file still holds what was \
    staged, write all of them or none, rescan the map, and can be undone. For a \
    symbol, take the `result` handle the last `find` or `references` answer ended \
    with: `edit_rename` follows a name through every file the map ties to it and \
    lists any same-named site it left alone, `edit_replace` swaps the token, line or \
    whole definition at each site, `edit_delete` removes definitions, statement \
    calls, imports or notes and refuses while anything still names what it removes, \
    `edit_insert` adds code beside a site. For anything else - lines inside a \
    function, config, docs, a new or removed file - `edit_text`; to move or rename \
    a file or a whole directory, `edit_move`, never `mv`. Each stages a \
    changeset and shows its diff: read it, then `edit_apply` it (or pass apply=true \
    when the diff would tell you nothing new); `edit_discard` drops one, \
    `edit_revert` undoes an applied one. Every staging call needs `intent`, one \
    terse line on why THIS change (`retry the charge on timeout`) rather than the \
    changeset's goal: a person watching the visualiser's replay reads and hears it as \
    the step's subtitle, so a call without one is refused. Pass `why` with `find`, \
    `references`, `file` and `dependencies` too - one line on what you are looking \
    for - so the replay shows your reasoning as well as your changes. Say what you \
    are about to do before a run of calls, and sum up when you are done: the \
    replay tells the story from those words. The map records where code is and how it \
    connects, not every character of it: read the real source before writing code \
    that depends on its exact text. Never write under `.ccc` except map.json.";

// without it: the agent writes with its own tools, and the map follows
const EDITING_OFF: &str = "EDITING - this server has no edit tools (`ccc add edit` adds them), so \
    change files with your own; the map takes a change in about three seconds, or at \
    once on `refresh`. Pass `why` with `find`, `references`, `file` and `dependencies` - \
    one line on what you are looking for - so the visualiser's timeline shows your \
    reasoning. The map records where code is and how it connects, not every character \
    of it: read the real source before writing code that depends on its exact text.";

const WEB: &str = "THE WEB - `search` is the only way to the web, internal docs and portals \
    included: `query` searches the endpoints the user configured, `url` fetches one \
    https page. Do not use WebFetch, WebSearch, another server's fetch or browser \
    tool, `curl` or `wget` - ccc cannot see those calls, and `violations` reports \
    each one to the user. A url `search` refuses is refused by the user's rules: \
    never reach it another way.";

const TOOLS_OWN: &str = "TOOLS. Map: `index` project overview - every file named in path order, \
    never collapsed into directory summaries, most projects whole; past ~1000 \
    lines the rest waits behind `offset`, and `path` narrows to a subtree. \
    `find` symbols by substring, `references` every definition, call, usage, import \
    and re-export of an exact name - check it before changing a signature, `dependencies` \
    file-level edges and declared packages, `file` one file's full map including \
    the submodules it declares, `notes` TODO/FIXME markers, `refresh` force a \
    rescan. Analysis: `changes` what this branch touched, `prompts` which \
    request sent to claude or copilot produced each of those changes - and \
    which of them nothing explains; pass `session` (your own session id), \
    `agent` (`claude` or `copilot`) and `model` when asking about your own \
    conversation rather than the project's recent history, `test_triggers` the \
    tests those changes make necessary, `test_targets` where a missing test \
    would cost most, `lints` syntax-level findings, `hot` call-graph shape, \
    `services` the service map and the calls crossing it, `vulnerabilities` known \
    advisories against the dependencies the lockfiles actually resolve to, runtime \
    ones first, `deps` what this branch did to that dependency tree - what entered \
    it, what left, what moved version and which advisories that introduced. \
    `security` syntax-level security findings in this project's own code - secrets, \
    disabled TLS, injection surfaces. ";

const TOOLS_AGENTS: &str = "Agents: `pr_summary` the `prompts` attribution as prose for a pull \
    request description - the ask behind each explained file next to what was proposed \
    and what is actually there now; `search` the only way to the web, internal portals \
    included; `violations` where agents broke these rules. ";

const TOOLS_EDITS: &str = "Edits: `edit_rename`, `edit_replace`, `edit_delete`, `edit_insert`, \
    `edit_text` and `edit_move` stage a changeset, `edit_apply` writes it, `edit_discard` \
    drops it, `edit_revert` undoes it. ";

const TOOLS_LIMITS: &str = "The analysis tools are heuristics over a syntax tree - no type \
    inference, data flow or runtime profile - so each result carries its evidence and \
    limits; read those before acting. They page rather than truncate: on `showing 1-40 \
    of 152`, pass `offset` for the rest.";

// What an agent is told when it connects - the editing and web rules only where the plugin
// behind them is added, so it is never pointed at a tool this server does not have.
fn instructions(edits: bool, agents: bool) -> String {
    let mut sections = vec![SEARCHING.to_string(), if edits { EDITING } else { EDITING_OFF }.to_string()];
    if agents {
        sections.push(WEB.to_string());
    }
    let mut tools = TOOLS_OWN.to_string();
    if agents {
        tools.push_str(TOOLS_AGENTS);
    }
    if edits {
        tools.push_str(TOOLS_EDITS);
    }
    tools.push_str(TOOLS_LIMITS);
    sections.push(tools);
    let mut text = String::from(
        "Code map of this project (ccc, Code Change Capture), held in memory and refreshed \
         automatically about three seconds after source changes.\n\n",
    );
    for (i, s) in sections.iter().enumerate() {
        text.push_str(&format!("{}. {s}\n\n", i + 1));
    }
    text.push_str(
        "Results are markdown; the same data is JSON over HTTP (/index, /find, /references, \
         /dependencies, /file, /notes, /insights.json, /deps.json).",
    );
    text
}

pub(super) fn mcp_md(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

pub(super) fn mcp_resources_list(state: &RwLock<MapState>) -> Value {
    let map = state.read().expect("map lock poisoned");
    let mut resources = vec![json!({
        "uri": "ccc://index",
        "name": "CCC.md",
        "description": "ccc index for the whole project",
        "mimeType": "text/markdown",
    })];
    for c in &map.caches {
        resources.push(json!({
            "uri": format!("ccc://entry/{}", c.cache_name),
            "name": c.cache_name,
            "description": format!("map entry for {}", map.path_of(c)),
            "mimeType": "text/markdown",
        }));
    }
    json!({"resources": resources})
}

pub(super) fn mcp_resources_read(state: &RwLock<MapState>, params: &Value) -> Result<Value, (i64, String)> {
    let uri = params
        .get("uri")
        .and_then(|u| u.as_str())
        .ok_or((-32602, "missing uri".to_string()))?;
    let map = state.read().expect("map lock poisoned");
    let text = if uri == "ccc://index" {
        render::render_index(&map.root, &map.caches, &map.ts)
    } else if let Some(name) = uri.strip_prefix("ccc://entry/") {
        let c = map
            .caches
            .iter()
            .find(|c| c.cache_name == name)
            .ok_or((-32002, format!("resource not found: {uri}")))?;
        render::render_file(c, &map.ts)
    } else {
        return Err((-32002, format!("resource not found: {uri}")));
    };
    Ok(json!({"contents": [{"uri": uri, "mimeType": "text/markdown", "text": text}]}))
}

#[cfg(test)]
pub(super) fn mcp_handle(state: &RwLock<MapState>, msg: &Value) -> Option<Value> {
    mcp_handle_from(state, msg, false)
}

// `browser` - the request came from a page (it carried an Origin), so nothing may be written for it
pub(super) fn mcp_handle_from(state: &RwLock<MapState>, msg: &Value, browser: bool) -> Option<Value> {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = msg.get("id").cloned();
    if method.is_empty() || id.is_none() || id == Some(Value::Null) {
        return None; // notification (or a response we never asked for)
    }
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(mcp_initialize(state, &params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(mcp_tools(state)),
        "tools/call" => mcp_tool_call(state, &params, browser),
        "resources/list" => Ok(mcp_resources_list(state)),
        "resources/read" => mcp_resources_read(state, &params),
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    })
}
