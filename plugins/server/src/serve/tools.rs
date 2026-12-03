use super::*;

// the tools the agents plugin answers - asked of a server without it, each says how to add it
pub(super) const AGENTS_TOOLS: &[&str] = &["search", "violations", "pr_summary"];

// `browser` - the request carried an Origin header, which agents never send and a page always does
pub(super) fn mcp_tool_call(state: &RwLock<MapState>, params: &Value, browser: bool) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or((-32602, "missing tool name".to_string()))?;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let arg = |k: &str| args.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());

    if name.starts_with("edit_") {
        if browser {
            return Ok(mcp_md(
                "error: the edit tools refuse requests from a browser page - only an agent's MCP client may write to this project",
                true,
            ));
        }
        return Ok(edit_tool_call(state, name, &args));
    }

    if name == "refresh" {
        return match rescan(state) {
            Ok((before, after, ts)) => Ok(mcp_md(&format!("rescanned: {before} -> {after} files (generated {ts})"), false)),
            Err(e) => Ok(mcp_md(&format!("error: {e}"), true)),
        };
    }

    if AGENTS_TOOLS.contains(&name) {
        // the web and the transcripts are an agent's to reach, never a page's
        if browser && name != "pr_summary" {
            return Ok(mcp_md(&format!("error: `{name}` refuses requests from a browser page - only an agent's MCP client may use it"), true));
        }
        // a slow portal must not hold the map
        let ext = Arc::clone(&state.read().expect("map lock poisoned").ext);
        return Ok(match ext.call("agents", "tool", json!({ "name": name, "args": args })) {
            Ok(v) => mcp_md(v["text"].as_str().unwrap_or_default(), v["error"].as_bool().unwrap_or(false)),
            Err(f) => mcp_md(&format!("error: `{name}` - {f}"), true),
        });
    }

    let map = state.read().expect("map lock poisoned");
    // `file` returns the rendered markdown by default; `structured: true` swaps
    // it for spans plus the intra-file call graph. One representation per call -
    // returning both duplicated the same content at roughly 3x the tokens.
    let structured = args
        .get("structured")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // what a read tool's answer named, so the timeline shows the agent looking
    let mut looked: Option<(String, Sites)> = None;
    let out: Result<String, String> = match name {
        "security" => {
            let include_tests = args
                .get("include_tests")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let floor = match arg("min_severity").as_deref().unwrap_or("low") {
                "high" => sast::Severity::High,
                "medium" | "moderate" => sast::Severity::Medium,
                _ => sast::Severity::Low,
            };
            Ok(md_security(
                &map.sast_report(include_tests),
                floor,
                arg("rule").as_deref(),
            ))
        }
        "vulnerabilities" => {
            let offline = args
                .get("offline")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let with_dev = args.get("dev").and_then(|v| v.as_bool()).unwrap_or(true);
            Ok(md_vulnerabilities(&map.audit_report(offline), offline, with_dev))
        }
        "deps" => map
            .deps_report(arg("base").as_deref())
            .map(|(label, r)| deps::markdown(&r, &label)),
        "index" => Ok(md_index(
            &q_index(&map, arg("path").as_deref()),
            &Page::from(&args, INDEX_DEFAULT_ROWS),
        )),
        "find" => {
            let query = arg("query").unwrap_or_default();
            q_find(&map, &query, arg("kind").as_deref().unwrap_or("any")).map(|v| {
                looked = Some((query.clone(), sites_of(&v, "results", None)));
                let (qualifier, name) = split_query(&query);
                let kept = json!({"kind": "find", "answer": v, "pattern": name, "qualified": qualifier.is_some()});
                md_find(&v) + &handle_line(&map, kept)
            })
        }
        "references" => {
            let symbol = arg("symbol").unwrap_or_default();
            q_references(&map, &symbol).map(|v| {
                let mut sites = sites_of(&v, "definitions", Some(true));
                sites.extend(sites_of(&v, "references", Some(false)));
                looked = Some((symbol.clone(), sites));
                let kept = json!({"kind": "references", "answer": v});
                md_references(&v) + &handle_line(&map, kept)
            })
        }
        "dependencies" => q_dependencies(&map, arg("file").as_deref()).map(|v| {
            looked = v["file"].as_str().map(|f| (f.to_string(), vec![(f.to_string(), 0, true)]));
            md_dependencies(&v)
        }),
        "file" => q_file(&map, &arg("path").unwrap_or_default()).map(|v| {
            looked = v["path"].as_str().map(|p| (p.to_string(), vec![(p.to_string(), 0, true)]));
            if structured {
                md_file_structured(&v)
            } else {
                jstr(&v, "markdown")
            }
        }),
        "notes" => Ok(md_notes(&q_notes(&map, arg("marker").as_deref()))),
        "changes" => {
            let a = map.analysis(arg("base").as_deref());
            Ok(md_changes(&a["changes"], Page::from(&args, 40)))
        }
        "prompts" => {
            let session = arg("session");
            let agent = arg("agent");
            let model = arg("model");
            match agent.as_deref() {
                Some(a) if !matches!(a, "claude" | "copilot") => {
                    Err(format!("agent wants `claude` or `copilot`, got '{a}'"))
                }
                _ => {
                    let v = if session.is_some() || agent.is_some() || model.is_some() {
                        prompts_filtered(
                            &map.root,
                            &map.root_label,
                            arg("base").as_deref(),
                            session.as_deref(),
                            agent.as_deref(),
                            model.as_deref(),
                        )
                    } else {
                        map.analysis(arg("base").as_deref())["changes"].clone()
                    };
                    Ok(md_prompts(&v, Page::from(&args, 25)))
                }
            }
        }
        "test_triggers" => match arg("select").as_deref() {
            Some(s) if !matches!(s, "safe" | "minimal") => Err(format!("select wants `safe` or `minimal`, got '{s}'")),
            select => {
                let a = map.analysis(arg("base").as_deref());
                Ok(md_triggers(&a["test_triggers"], &a["test_targets"], select, Page::from(&args, 25)))
            }
        },
        "test_targets" => {
            let a = map.analysis(None);
            Ok(md_targets(
                &a["test_targets"],
                arg("kind").as_deref(),
                Page::from(&args, 15),
            ))
        }
        "lints" => {
            let a = map.analysis(None);
            md_lints(&a["lints"], arg("rule").as_deref(), Page::from(&args, 40))
        }
        "hot" => {
            let view = arg("view");
            match view.as_deref() {
                Some(v) if !HOT_VIEWS.contains(&v) => Err(format!(
                    "unknown view '{v}'; expected one of {}",
                    HOT_VIEWS.join(", ")
                )),
                _ => {
                    let a = map.analysis(None);
                    Ok(md_hot(&a["hot"], view.as_deref(), Page::from(&args, 15)))
                }
            }
        }
        "services" => {
            let a = map.analysis(None);
            Ok(md_services(
                &a["services"],
                arg("service").as_deref(),
                Page::from(&args, 25),
            ))
        }
        _ => return Err((-32602, format!("unknown tool '{name}'"))),
    };
    // an agent's reads are its looks, onto the visualiser's timeline - a page reading for itself is not
    if let Some((what, sites)) = looked.filter(|_| !browser) {
        map.ext.notify("vis", "look", json!({ "tool": name, "what": what, "sites": sites, "why": arg("why") }));
    }
    Ok(match out {
        Ok(text) => mcp_md(&text, false),
        Err(e) => mcp_md(&format!("error: {e}"), true),
    })
}

// the sites a read tool's answer named, each as (file, line, main)
type Sites = Vec<(String, usize, bool)>;

// The sites a find or references answer listed. Unless `main` says, a
// definition is what was looked for and a call or use what was found around it.
fn sites_of(v: &Value, key: &str, main: Option<bool>) -> Sites {
    v[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let file = r["file"].as_str()?.to_string();
            let line = r["line"].as_u64()? as usize;
            let definition = matches!(r["kind"].as_str(), Some("func" | "const" | "type"));
            Some((file, line, main.unwrap_or(definition)))
        })
        .collect()
}

// The handle an edit tool takes, closing a `find` / `references` answer that has sites - the
// edit plugin keeps it, so a server without that plugin offers none.
fn handle_line(map: &MapState, kept: Value) -> String {
    match map.ext.call("edit", "record", kept) {
        Ok(v) => v["line"].as_str().unwrap_or_default().to_string(),
        Err(_) => String::new(),
    }
}

// The write tools, which the edit plugin answers - everything else here only reads. The
// call carries the map's generation, so the plugin reads the project again when it is behind.
fn edit_tool_call(state: &RwLock<MapState>, name: &str, args: &Value) -> Value {
    let (ext, gen) = {
        let map = state.read().expect("map lock poisoned");
        (Arc::clone(&map.ext), map.gen)
    };
    let (mut text, wrote) = match ext.call("edit", "tool", json!({ "name": name, "args": args, "gen": gen })) {
        Ok(v) if !v["error"].as_bool().unwrap_or(false) => {
            // the visualiser's timeline takes each step before the rescan below, so it finds the
            // write on disk as the step's own and not a change by hand - a call waited on, as a
            // notice could reach it after the rescan's; without the vis plugin there is none to tell
            let _ = ext.call("vis", "steps", json!({ "tool": name, "activity": v["activity"] }));
            (v["text"].as_str().unwrap_or_default().to_string(), v["wrote"].as_bool().unwrap_or(false))
        }
        Ok(v) => return mcp_md(v["text"].as_str().unwrap_or_default(), true),
        Err(f) => return mcp_md(&format!("error: `{name}` - {f}"), true),
    };
    // a write landed - fold it into the map before anyone asks again
    if wrote {
        match rescan(state) {
            Ok((_, after, ts)) => text.push_str(&format!("map rescanned: {after} files (generated {ts})\n")),
            Err(e) => text.push_str(&format!("the map did not rescan ({e}) - call `refresh`\n")),
        }
    }
    mcp_md(&text, false)
}
