use crate::{replay, runccc, voice};
use ccc_core::step::keeps_texts;
use ccc_plugin::page::{Page, Request};
use ccc_plugin::serve::text_param;
use ccc_plugin::{Fault, Handler};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

pub fn handler() -> Handler {
    let served: Arc<RwLock<Option<PathBuf>>> = Arc::default();
    Arc::new(move |method: &str, params: Value| {
        if method == ccc_plugin::HELLO {
            let root = PathBuf::from(params["root"].as_str().ok_or_else(|| Fault::new(400, "missing `root`"))?);
            *served.write().unwrap_or_else(|p| p.into_inner()) = Some(root);
            return Ok(json!({}));
        }
        let root = served
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| Fault::new(503, "the replay plugin was not told which project it serves"))?;
        match method {
            "page" => {
                let req: Request = serde_json::from_value(params).map_err(|e| Fault::new(400, format!("not a page request: {e}")))?;
                Ok(page(&root, &req).to_value())
            }
            "step" => {
                let seq = params["seq"].as_u64().ok_or_else(|| Fault::new(400, "missing `seq`"))?;
                step(&root, text_param(&params, "branch")?, seq)
            }
            _ => Err(Fault::new(404, format!("the replay plugin has no `{method}`"))),
        }
    })
}

// the key service's refusal as this plugin's - its status kept, so the page says why
fn fault(why: runccc::Fault) -> Fault {
    Fault::new(why.status(), why.to_string())
}

fn no_replay(branch: &str) -> Fault {
    Fault::new(400, format!("no replay for '{branch}'"))
}

// One step of a branch's saved replay with the text each side of its files held, sealed ones opened.
// `files` is none where one is gone, and the step is shown undrawn.
fn step(root: &Path, branch: &str, seq: u64) -> Result<Value, Fault> {
    if !replay::branch_ok(branch) {
        return Err(no_replay(branch));
    }
    let event = replay::steps(root, branch)
        .map_err(fault)?
        .into_iter()
        .find(|v| v["seq"].as_u64() == Some(seq))
        .ok_or_else(|| Fault::new(404, format!("no step {seq} in {branch}'s replay")))?;
    let files = texts(root, &event);
    Ok(json!({ "event": event, "files": files }))
}

// a side the step had no file on is none; one it had must still be there
fn texts(root: &Path, event: &Value) -> Option<Vec<Value>> {
    if !keeps_texts(event) {
        return None;
    }
    let text = |v: &Value| match v.as_str() {
        Some(id) => replay::text_of(root, id).map(Some),
        None => Some(None),
    };
    event["texts"]
        .as_array()?
        .iter()
        .map(|t| Some(json!({ "path": t["path"].as_str()?, "before": text(&t["before"])?, "after": text(&t["after"])? })))
        .collect()
}

// a saved replay's steps grouped by the ask each carries - the story travels with the replay, so a reviewer needs no transcript
fn asks(steps: &[Value]) -> Value {
    let mut groups: Vec<(&str, Value, Vec<Value>, Vec<Value>)> = Vec::new();
    for v in steps {
        let kind = if v["by"] == "human" {
            "hand"
        } else if v["ask"].is_object() {
            "ask"
        } else {
            "agent"
        };
        let id = v["ask"]["id"].as_str().unwrap_or_default();
        match groups.last_mut() {
            Some((k, a, seqs, beats)) if *k == kind && a["id"].as_str().unwrap_or_default() == id => {
                seqs.push(v["seq"].clone());
                beats.push(v["beat"].clone());
            }
            _ => groups.push((kind, v["ask"].clone(), vec![v["seq"].clone()], vec![v["beat"].clone()])),
        }
    }
    json!({
        "groups": groups
            .into_iter()
            .map(|(kind, ask, seqs, beats)| json!({"kind": kind, "steps": seqs, "beats": beats, "ask": if ask.is_object() { ask } else { Value::Null }}))
            .collect::<Vec<_>>(),
    })
}

// The pages under `/vis` that are a saved replay's or the narration voice's - the server
// hands this plugin those, and the visualiser the rest.
fn page(root: &Path, req: &Request) -> Page {
    let named = req.get("replay").unwrap_or_default();
    let branch = Some(named).filter(|b| replay::branch_ok(b));
    let refused = |f: Fault| Page::error(f.status, f.message);
    match (req.method.as_str(), req.path.as_str()) {
        // a branch's saved replay as the timeline's events, numbered from one - its narration
        // fetched meanwhile, so the voice is there when it plays - and an encrypted one opened
        // through the key service afresh, which says why it will not open: not on the team,
        // not paid for, not signed in
        ("GET", "/vis/events") => {
            let Some(b) = branch else { return refused(no_replay(named)) };
            let (r, fetching) = (root.to_path_buf(), b.to_string());
            std::thread::spawn(move || replay::fetch_voice(&r, &fetching));
            match replay::open(root, b) {
                Ok(steps) => {
                    let steps: Vec<Value> = steps
                        .into_iter()
                        .map(|mut v| {
                            v["snapshot"] = json!(keeps_texts(&v));
                            v
                        })
                        .collect();
                    Page::json(json!({
                        "boot": 0,
                        "latest": steps.len(),
                        "first": steps.first().map(|v| v["seq"].clone()),
                        "replay": b,
                        "events": steps,
                    }))
                }
                Err(why) => refused(fault(why)),
            }
        }
        ("GET", "/vis/asks") => match branch.map(|b| replay::steps(root, b)) {
            None => refused(no_replay(named)),
            Some(Ok(steps)) => Page::json(asks(&steps)),
            Some(Err(why)) => refused(fault(why)),
        },
        // the narration voice - where it stands, fetching it once, its files, and the lines it read
        ("GET", "/vis/voice") => Page::json(voice::status()),
        ("POST", "/vis/voice/download") => match voice::start_download() {
            Ok(()) => Page::json(voice::status()),
            Err(e) => Page::error(500, format!("{e:#}")),
        },
        ("GET", p) if p.starts_with("/vis/voice/file/") => match voice::file(&p["/vis/voice/file/".len()..]) {
            Some((path, ty)) => Page::file(path, ty),
            None => Page::error(404, "no such voice file here - the voice is not downloaded yet"),
        },
        // a line kept on this machine, else one a teammate's replay carries
        ("GET", p) if p.starts_with("/vis/voice/line/") => {
            let name = &p["/vis/voice/line/".len()..];
            let carried = || {
                let ty = voice::line_type(name)?;
                replay::voice_line(root, name).map(|b| (b, ty))
            };
            match voice::line(name).or_else(carried) {
                Some((bytes, ty)) => Page::bytes(&bytes, ty),
                None => Page::error(404, format!("no line {name} kept")),
            }
        }
        ("POST", p) if p.starts_with("/vis/voice/line/") => {
            let name = &p["/vis/voice/line/".len()..];
            let body = req.body_bytes();
            match voice::keep_line(name, &body) {
                Ok(()) => {
                    // the step it reads noted, so the branch's replay carries it
                    let _ = voice::note_line(root, name, &body);
                    Page::json(json!({"kept": true}))
                }
                Err(e) => Page::error(400, format!("{e:#}")),
            }
        }
        // a teammate's replay, for a reviewer to play - the replays held, and fetching theirs
        ("GET", "/vis/replays") => {
            if req.get("fetch").is_some() {
                if let Err(e) = replay::fetch_replays(root) {
                    return Page::error(502, format!("{e:#}"));
                }
            }
            // where map.json encrypts replays, any a teammate's older ccc left in the clear is said
            let clear = match runccc::team(root) {
                Ok(Some(_)) => replay::held_in_the_clear(root),
                _ => Vec::new(),
            };
            Page::json(json!({"replays": replay::list(root), "branch": replay::branch_of(root), "in_the_clear": clear}))
        }
        (m, p) => Page::error(404, format!("no route {m} {p} among the replays")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // a saved replay groups by the ask each step carries, a change by hand on its own
    #[test]
    fn a_replays_steps_group_by_the_ask_they_carry() {
        let step = |seq: u64, by: &str, ask: Option<&str>| json!({"seq": seq, "by": by, "ask": ask.map(|a| json!({"id": a})), "beat": 0});
        let v = asks(&[step(1, "agent", Some("a")), step(2, "agent", Some("a")), step(3, "human", None), step(4, "agent", None), step(5, "agent", Some("b"))]);
        let got: Vec<(&str, Option<&str>, usize)> = v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (g["kind"].as_str().unwrap(), g["ask"]["id"].as_str(), g["steps"].as_array().unwrap().len()))
            .collect();
        assert_eq!(got, [("ask", Some("a"), 2), ("hand", None, 1), ("agent", None, 1), ("ask", Some("b"), 1)]);
    }

    // a page that names no replay, or one no ref could be, is refused before git is asked
    #[test]
    fn a_replay_page_names_a_branch_a_ref_could_be() {
        let root = std::env::temp_dir();
        for path in ["/vis/events", "/vis/asks"] {
            let req = Request::new("GET", path, [("replay".to_string(), "../etc".to_string())].into(), b"");
            assert_eq!(page(&root, &req).status, 400, "{path}");
        }
        assert_eq!(step(&root, "-x", 1).unwrap_err().status, 400);
    }
}
