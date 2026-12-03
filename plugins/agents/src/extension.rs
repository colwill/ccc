use crate::{pr_summary, search, violations};
use ccc_plugin::tools::{answer, tool, WHY_DOC};
use ccc_plugin::{Fault, Handler};
use ccc_prompts::prompts::{prompts, PromptsOptions};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

// the project a host serves, and the rules `search` keeps to
struct Served {
    root: PathBuf,
    label: String,
    policy: search::Policy,
}

pub fn handler() -> Handler {
    let served: Arc<RwLock<Option<Served>>> = Arc::default();
    Arc::new(move |method: &str, params: Value| match method {
        ccc_plugin::HELLO => {
            let s = hello(&params)?;
            let describe = s.policy.describe();
            *served.write().unwrap_or_else(|p| p.into_inner()) = Some(s);
            Ok(json!({ "search": describe }))
        }
        "tools" => Ok(json!({ "tools": tools() })),
        "tool" => {
            let guard = served.read().unwrap_or_else(|p| p.into_inner());
            let s = guard.as_ref().ok_or_else(|| Fault::new(503, "the agents plugin was not told which project it serves"))?;
            let name = params["name"].as_str().unwrap_or_default();
            Ok(call(s, name, &params["args"]))
        }
        _ => Err(Fault::new(404, format!("the agents plugin has no `{method}`"))),
    })
}

fn hello(params: &Value) -> Result<Served, Fault> {
    let root = PathBuf::from(params["root"].as_str().ok_or_else(|| Fault::new(400, "missing `root`"))?);
    let s = &params["search"];
    let list = |k: &str| -> Vec<String> { s[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect() };
    let mode = search::Mode::parse(s["mode"].as_str().unwrap_or("none")).map_err(|e| Fault::new(400, e))?;
    let policy = search::Policy::new(mode, &list("urls"), &list("endpoints")).map_err(|e| Fault::new(400, e))?;
    let label = root.file_name().and_then(|n| n.to_str()).unwrap_or(".").to_string();
    Ok(Served { root, label, policy })
}

// one tool's answer
fn call(s: &Served, name: &str, args: &Value) -> Value {
    let arg = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let num = |k: &str| args.get(k).and_then(|v| v.as_u64());
    // a page of a list: `offset`, and `limit` up to 500
    let page = |default: usize| (num("offset").unwrap_or(0) as usize, (num("limit").unwrap_or(default as u64) as usize).clamp(1, default.max(500)));
    match name {
        "search" => match search::run(&s.policy, arg("query").as_deref(), arg("url").as_deref(), arg("endpoint").as_deref(), num("offset").unwrap_or(0) as usize) {
            Ok(text) => answer(text, false),
            Err(e) => answer(format!("error: {e}"), true),
        },
        "violations" => {
            let opts = violations::Options {
                since_days: num("since"),
                session: arg("session"),
                rules: arg("rule").as_deref().and_then(violations::Rule::parse).into_iter().collect(),
            };
            let (offset, limit) = page(40);
            answer(violations::markdown(&violations::check(&s.root, &opts), offset, limit), false)
        }
        "pr_summary" => {
            let opts = PromptsOptions { base: arg("base"), agent: arg("agent"), session: arg("session"), model: arg("model"), ..Default::default() };
            if let Some(a) = opts.agent.as_deref().filter(|a| !matches!(*a, "claude" | "copilot")) {
                return answer(format!("error: agent wants `claude` or `copilot`, got '{a}'"), true);
            }
            match prompts(&s.root, &s.label, &opts) {
                Ok(report) => {
                    let (offset, limit) = page(pr_summary::DEFAULT_LIMIT);
                    answer(pr_summary::markdown(&report, Some(limit), offset), false)
                }
                Err(e) => answer(pr_summary::unavailable(&e.to_string()), false),
            }
        }
        _ => answer(format!("error: the agents plugin has no tool '{name}'"), true),
    }
}

// the tools this plugin adds to `ccc run` - each only reads, and `search` reaches past the project
pub fn tools() -> Vec<Value> {
    let tools = vec![
        tool(
            "pr_summary",
            "ANSWERS what should the pull request description say: the same attribution `prompts` computes, written as prose a reviewer can read start to finish instead of a citation list. Per explained file: the request behind it, and - only where the evidence pins an exact span (`content-match`) - what the model actually wrote there next to what is in the file now, so a reviewer sees the ask reshaped after a look at it rather than a black box of changes from an unnamed model. A file whose evidence is weaker (`tool-edit`, `temporal`) says why there is nothing to compare instead of fabricating one. Same `base`/`session`/`agent`/`model` filters as `prompts` - and the same reason to pass `session`/`agent`/`model`: to scope this to your own conversation rather than every recent one against this project. The underlying data is also available as JSON via `prompts`.",
            json!({
                "base": {"type": "string", "description": "git ref to diff against (default: merge-base with origin/main, main, origin/master or master - first that exists)"},
                "session": {"type": "string", "description": "restrict to exactly one conversation: the calling agent's own session id, self-reported"},
                "agent": {"type": "string", "enum": ["claude", "copilot"], "description": "restrict to one agent's records; pass your own identity alongside `session`"},
                "model": {"type": "string", "description": "self-reported model name for the calling session. Only takes effect together with `session`, and only fills turns that don't already carry one"},
                "limit": {"type": "integer", "description": "explained files per page (default 15, max 500)"},
                "offset": {"type": "integer", "description": "explained files to skip (default 0)"},
            }),
            &[],
        ),
        tool(
            "search",
            "USE INSTEAD OF WebFetch, WebSearch, a browser or fetch tool from another MCP server, curl or wget for anything on the web - internal docs and portals included. `query` runs a search against the endpoints the user configured (search pages with `{query}` where the words go) and returns each one's results as text, links written `[text](url)`; `url` fetches one https page as text - follow a result's link this way. https only. Every request, redirects included, passes the user's rules: in `allow` mode only listed urls are reachable, in `block` mode listed urls are refused, and with no mode any https url goes. A refusal names the rule that refused it - do not reach the url another way: `violations` reports that to the user. Long pages page: pass `offset` for the rest.",
            json!({
                "query": {"type": "string", "description": "words to search the configured endpoints for"},
                "url": {"type": "string", "description": "one https page to fetch as text, instead of a query"},
                "endpoint": {"type": "string", "description": "only the endpoints whose template contains this, e.g. `wiki` (optional)"},
                "offset": {"type": "integer", "description": "lines to skip (default 0)"},
                "why": {"type": "string", "description": WHY_DOC},
            }),
            &[],
        ),
        tool(
            "violations",
            "ANSWERS whether any agent on this project broke ccc's rules, read from the agents' own transcripts (Claude Code, subagents included): writing project files around ccc's edit tools (Edit/Write, `sed -i`, `>` or `tee`, `cp`/`mv`/`rm`), searching or listing the project with Grep/Glob or the shell (`grep`, `rg`, `find`, `ls`, or a `cat` of a glob) instead of ccc's tools - reading a named file is fine, reaching the web outside `search` (WebFetch, WebSearch, another MCP server's fetch or browser tool, `curl`, `wget`), and urls `search` refused. Each violation carries its time, session, tool, the command or input, the files or urls it touched, and the ccc tool that does the job instead. Narrow with `rule`, `session` or `since` (days); pages with `offset`.",
            json!({
                "rule": {"type": "string", "enum": ["writes-outside-ccc", "shell-exploration", "web-outside-search", "blocked-url"], "description": "only this rule (optional)"},
                "session": {"type": "string", "description": "only this session id (optional)"},
                "since": {"type": "integer", "description": "only calls from the last N days (optional)"},
                "limit": {"type": "integer", "description": "violations per page (default 40)"},
                "offset": {"type": "integer", "description": "violations to skip (default 0)"},
            }),
            &[],
        ),
    ];
    tools
        .into_iter()
        .map(|mut t| {
            let web = t["name"] == "search";
            t["annotations"] = if web { json!({"readOnlyHint": true, "openWorldHint": true}) } else { json!({"readOnlyHint": true}) };
            t
        })
        .collect()
}
