use super::*;

// percent-decoder for query components (`%2F`, `+` as space)
fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(url: &str) -> (String, BTreeMap<String, String>) {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let mut params = BTreeMap::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(url_decode(k), url_decode(v));
    }
    (path.to_string(), params)
}

// only loopback origins - plus "null", the Origin a browser sends for pages
// opened from file:// (the generated `ccc changes --html` report)
pub(super) fn origin_ok(origin: Option<&str>) -> bool {
    let Some(origin) = origin else { return true };
    if origin == "null" {
        return true;
    }
    let host = origin
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let host = host.split([':', '/']).next().unwrap_or("");
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

pub(super) enum ReplyBody {
    Json(Value),
    Html(String),
    Empty,
    // a small file's bytes, with their media type
    Bytes(Vec<u8>, String),
    // a file streamed from disk - the voice's model runs to hundreds of megabytes
    File(PathBuf, String),
}

pub(super) struct Reply {
    pub(super) status: u16,
    pub(super) body: ReplyBody,
}

fn ok(body: Value) -> Reply {
    Reply {
        status: 200,
        body: ReplyBody::Json(body),
    }
}

fn bad(status: u16, msg: impl Into<String>) -> Reply {
    Reply {
        status,
        body: ReplyBody::Json(json!({"error": msg.into()})),
    }
}

// fragment endpoints always answer 200 with self-describing HTML (soft
// errors styled inline) so HTMX swaps them without error-handling config
fn html_ok(html: String) -> Reply {
    Reply {
        status: 200,
        body: ReplyBody::Html(html),
    }
}

// A page a plugin answers: the request handed over as it was read, the answer served as the
// plugin says - a plugin not added here answers 404 with how to add it.
fn plugin_page(state: &RwLock<MapState>, plugin: &str, method: &str, path: &str, params: &BTreeMap<String, String>, body: &[u8]) -> Reply {
    let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
    let req = ccc_plugin::page::Request::new(method, path, params.clone(), body);
    let answer = ext.call(plugin, "page", serde_json::to_value(&req).unwrap_or_default());
    match answer.map(serde_json::from_value::<ccc_plugin::page::Page>) {
        Ok(Ok(page)) => reply_of(page),
        Ok(Err(e)) => bad(502, format!("the {plugin} plugin answered with something that is not a page: {e}")),
        Err(f) => bad(f.status, f.message),
    }
}

fn reply_of(page: ccc_plugin::page::Page) -> Reply {
    use ccc_plugin::page::Body;
    let body = match page.body {
        Body::Json { value } => ReplyBody::Json(value),
        Body::Html { text } => ReplyBody::Html(text),
        Body::Bytes { base64, media } => ReplyBody::Bytes(ccc_plugin::page::decode(&base64), media),
        Body::File { path, media } => ReplyBody::File(path, media),
        Body::Empty => ReplyBody::Empty,
    };
    Reply { status: page.status, body }
}

// One step of a saved replay drawn each side: the replay plugin opens the texts the replay
// keeps of it - sealed ones with the keys it opened the replay with - and the visualiser draws them.
fn replay_step(state: &RwLock<MapState>, branch: &str, seq: Option<&str>) -> Reply {
    let Some(seq) = seq.and_then(|s| s.parse::<u64>().ok()) else {
        return bad(400, "missing ?seq=<n>");
    };
    let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
    let drawn = ext.call("replay", "step", json!({ "branch": branch, "seq": seq })).and_then(|step| ext.call("vis", "draw", step));
    match drawn {
        Ok(v) => ok(v),
        Err(f) => bad(f.status, f.message),
    }
}

pub(super) const ENDPOINTS: &[&str] = &[
    "GET /index[?path=<subtree>]",
    "GET /find?q=<substring>[&kind=func|const|note]",
    "GET /references?symbol=<name>",
    "GET /dependencies[?file=<path>]",
    "GET /deps.json[?base=<ref>] (what this branch did to the dependency tree)",
    "GET /file?path=<path>",
    "GET /notes[?marker=TODO]",
    "GET /health",
    "GET /prompts[?base=<ref>] (which claude/copilot request produced each change)",
    "GET /insights.json[?base=<ref>] (the whole analysis payload)",
    "GET /vis.json | /vis/code?file=<path> | /vis/flow?file=<path>&line=<n> (architecture levels)",
    "GET /vis/events?since=<n> | /vis/event?seq=<n> | /vis/asks (edit timeline: each step the edit tools took, and the ask behind it)",
    "GET /vis (architecture visualiser; off with --no-html, opened by --vis)",
    "POST /refresh",
    "POST /mcp (Model Context Protocol, JSON-RPC)",
    "GET /fragment/{find,references,dependencies,health} (HTML for HTMX)",
];

#[cfg(test)]
pub(super) fn route(state: &RwLock<MapState>, method: &str, url: &str, body: &[u8]) -> Reply {
    route_from(state, method, url, body, None)
}

// `origin` - the request's Origin header; agents send none, pages always do
pub(super) fn route_from(state: &RwLock<MapState>, method: &str, url: &str, body: &[u8], origin: Option<&str>) -> Reply {
    let (path, params) = parse_query(url);
    let get = |k: &str| params.get(k).map(|s| s.as_str());

    match (method, path.as_str()) {
        ("GET", "/") | ("GET", "/index") => {
            let map = state.read().expect("map lock poisoned");
            ok(q_index(&map, get("path")))
        }
        ("GET", "/health") => {
            let map = state.read().expect("map lock poisoned");
            ok(json!({
                "ok": true,
                "files": map.caches.len(),
                "generated": map.ts,
                "watch_secs": map.watch_secs,
                // `--ignore-skip`: code `ccc:skip` marks is mapped like the rest
                "ignore_skip": crate::extract::skips_ignored(),
                "version": ccc_plugin::host_version(env!("CARGO_PKG_VERSION")),
                "server": env!("CARGO_PKG_VERSION"),
            }))
        }
        ("GET", "/find") => {
            let Some(q) = get("q").or_else(|| get("query")) else {
                return bad(400, "missing ?q=<substring>");
            };
            let map = state.read().expect("map lock poisoned");
            match q_find(&map, q, get("kind").unwrap_or("any")) {
                Ok(v) => ok(v),
                Err(e) => bad(400, e),
            }
        }
        ("GET", "/references") => {
            let Some(symbol) = get("symbol") else {
                return bad(400, "missing ?symbol=<name>");
            };
            let map = state.read().expect("map lock poisoned");
            // a symbol that is genuinely absent is a 200 with zero hits and the
            // guidance to go with it; 400 is reserved for a malformed request
            match q_references(&map, symbol) {
                Ok(v) => ok(v),
                Err(e) => bad(400, e),
            }
        }
        ("GET", "/dependencies") => {
            let map = state.read().expect("map lock poisoned");
            match q_dependencies(&map, get("file")) {
                Ok(v) => ok(v),
                Err(e) => bad(404, e),
            }
        }
        ("GET", "/file") => {
            let Some(p) = get("path") else {
                return bad(400, "missing ?path=<relative path>");
            };
            let map = state.read().expect("map lock poisoned");
            match q_file(&map, p) {
                Ok(v) => ok(v),
                Err(e) => bad(404, e),
            }
        }
        ("GET", "/notes") => {
            let map = state.read().expect("map lock poisoned");
            ok(q_notes(&map, get("marker")))
        }
        // the attribution - `session` scopes it to one caller's own conversation
        ("GET", "/prompts") => {
            let map = state.read().expect("map lock poisoned");
            let session = get("session");
            let agent = get("agent");
            let model = get("model");
            if agent.is_some_and(|a| !matches!(a, "claude" | "copilot")) {
                return bad(400, "agent wants `claude` or `copilot`".to_string());
            }
            let c = if session.is_some() || agent.is_some() || model.is_some() {
                prompts_filtered(&map.root, &map.root_label, get("base"), session, agent, model)
            } else {
                map.analysis(get("base"))["changes"].clone()
            };
            ok(json!({
                "schema": crate::prompts::SCHEMA,
                "root": map.root_label,
                "base": c["base"],
                "turns": c["turns"],
                "changed_files": c["changed_files"]
                    .as_array()
                    .map(|fs| fs.iter().filter(|f| {
                        f["prompted_by"].as_array().is_some_and(|p| !p.is_empty())
                    }).cloned().collect::<Vec<_>>())
                    .unwrap_or_default(),
                "unattributed": c["unattributed"],
            }))
        }
        // dependency advisories
        ("GET", "/vulnerabilities.json") => {
            let map = state.read().expect("map lock poisoned");
            let offline = get("offline").is_some_and(|v| v == "1" || v == "true");
            ok(serde_json::to_value(map.audit_report(offline)).unwrap_or_else(|_| json!({})))
        }
        // what this branch did to the dependency tree
        ("GET", "/deps.json") => {
            let map = state.read().expect("map lock poisoned");
            match map.deps_report(get("base")) {
                Ok((_, r)) => ok(serde_json::to_value(&*r).unwrap_or_else(|_| json!({}))),
                Err(e) => bad(400, e),
            }
        }
        ("GET", "/insights.json") => {
            let map = state.read().expect("map lock poisoned");
            ok((*map.analysis(get("base"))).clone())
        }
        // The architecture visualiser and its timeline are the vis plugin's; a saved replay and
        // its narration the replay plugin's. Each is asked for the page, and one not added here
        // says how to add it. `--no-html` keeps the page itself back - the data behind it
        // answers either way - and `--vis` opens it.
        ("GET", "/vis") if !state.read().expect("map lock poisoned").html => bad(
            404,
            "the visualiser is disabled by `--no-html`; restart with `ccc run --vis` \
             (its data is at /vis.json either way)",
        ),
        // one step of a saved replay: its texts opened by the replay plugin, drawn by the visualiser
        ("GET", "/vis/event") if get("replay").is_some() => replay_step(state, get("replay").unwrap_or_default(), get("seq")),
        ("GET" | "POST", p) if p == "/vis/replays" || p.starts_with("/vis/voice") || (get("replay").is_some() && matches!(p, "/vis/events" | "/vis/asks")) => {
            plugin_page(state, "replay", method, p, &params, body)
        }
        ("GET" | "POST", p) if p == "/vis" || p == "/vis.json" || p.starts_with("/vis/") => plugin_page(state, "vis", method, p, &params, body),
        // HTML fragments for the HTMX live-query panel (always 200, errors inline)
        ("GET", "/fragment/health") => {
            let map = state.read().expect("map lock poisoned");
            html_ok(frag_health(&map))
        }
        ("GET", "/fragment/find") => {
            let map = state.read().expect("map lock poisoned");
            let q = get("q").or_else(|| get("query")).unwrap_or("");
            html_ok(match q_find(&map, q, get("kind").unwrap_or("any")) {
                Ok(v) => frag_find(&v),
                Err(e) => frag_err(&e),
            })
        }
        ("GET", "/fragment/references") => {
            let map = state.read().expect("map lock poisoned");
            html_ok(match q_references(&map, get("symbol").unwrap_or("")) {
                Ok(v) => frag_references(&v),
                Err(e) => frag_err(&e),
            })
        }
        ("GET", "/fragment/dependencies") => {
            let map = state.read().expect("map lock poisoned");
            let file = get("file").filter(|f| !f.trim().is_empty());
            html_ok(match q_dependencies(&map, file) {
                Ok(v) => frag_dependencies(&v),
                Err(e) => frag_err(&e),
            })
        }
        // CORS preflight (the file:// report page sends these before requests)
        ("OPTIONS", _) => Reply {
            status: 204,
            body: ReplyBody::Empty,
        },
        ("POST", "/refresh") => match rescan(state) {
            Ok((before, after, ts)) => ok(json!({
                "files_before": before,
                "files_after": after,
                "generated": ts,
            })),
            Err(e) => bad(500, format!("rescan failed: {e:#}")),
        },
        ("POST", "/mcp") => {
            let msg: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => {
                    return Reply {
                        status: 400,
                        body: ReplyBody::Json(json!({
                            "jsonrpc": "2.0", "id": null,
                            "error": {"code": -32700, "message": format!("parse error: {e}")},
                        })),
                    }
                }
            };
            match mcp_handle_from(state, &msg, origin.is_some()) {
                Some(resp) => ok(resp),
                // notification: acknowledged, no body
                None => Reply {
                    status: 202,
                    body: ReplyBody::Empty,
                },
            }
        }
        ("GET", "/mcp") | ("DELETE", "/mcp") => bad(405, "POST JSON-RPC messages to /mcp"),
        _ => Reply {
            status: 404,
            body: ReplyBody::Json(
                json!({"error": format!("no route {method} {path}"), "endpoints": ENDPOINTS}),
            ),
        },
    }
}

pub(super) fn handle_request(state: &RwLock<MapState>, mut request: tiny_http::Request) {
    let header_val = |name: &'static str| {
        request
            .headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str().to_string())
    };
    let origin = header_val("Origin");
    let cors_headers = header_val("Access-Control-Request-Headers");
    let method = request.method().as_str().to_string();
    let url = request.url().to_string();

    let allowed = origin_ok(origin.as_deref());
    let reply = if !allowed {
        bad(403, "cross-origin requests are not allowed")
    } else {
        let mut body = Vec::new();
        if request.as_reader().read_to_end(&mut body).is_err() {
            bad(400, "could not read request body")
        } else {
            route_from(state, &method, &url, &body, origin.as_deref())
        }
    };

    let header = |k: &str, v: &str| {
        tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
    };
    let mut response = match reply.body {
        ReplyBody::Empty => tiny_http::Response::empty(reply.status).boxed(),
        ReplyBody::Json(v) => {
            let data = serde_json::to_vec(&v).unwrap_or_else(|_| b"{}".to_vec());
            tiny_http::Response::from_data(data)
                .with_status_code(reply.status)
                .with_header(header("Content-Type", "application/json"))
                .boxed()
        }
        ReplyBody::Html(s) => tiny_http::Response::from_data(s.into_bytes())
            .with_status_code(reply.status)
            .with_header(header("Content-Type", "text/html; charset=utf-8"))
            .boxed(),
        ReplyBody::Bytes(data, ty) => tiny_http::Response::from_data(data)
            .with_status_code(reply.status)
            .with_header(header("Content-Type", &ty))
            .boxed(),
        ReplyBody::File(path, ty) => match std::fs::File::open(&path) {
            Ok(file) => tiny_http::Response::from_file(file)
                .with_status_code(reply.status)
                .with_header(header("Content-Type", &ty))
                .boxed(),
            Err(e) => tiny_http::Response::from_data(json!({"error": format!("reading {}: {e}", path.display())}).to_string().into_bytes())
                .with_status_code(404)
                .with_header(header("Content-Type", "application/json"))
                .boxed(),
        },
    };
    // CORS: echo an allowed origin (incl. "null" for file:// report pages) so
    // the browser-side HTMX panel can read responses; foreign origins got 403
    // above and no allow header, so they stay blocked
    if allowed {
        if let Some(o) = &origin {
            response = response
                .with_header(header("Access-Control-Allow-Origin", o))
                .with_header(header("Vary", "Origin"))
                .with_header(header("Access-Control-Allow-Methods", "GET, POST, OPTIONS"));
            let allow = cors_headers.as_deref().unwrap_or("Content-Type");
            response = response.with_header(header("Access-Control-Allow-Headers", allow));
        }
    }
    let _ = request.respond(response);
}
