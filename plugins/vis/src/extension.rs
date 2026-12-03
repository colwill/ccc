use crate::live::{self, Live, TIMELINE_STEPS};
use crate::{edit, vis};
use ccc_plugin::page::{Page, Request};
use ccc_plugin::{Fault, Handler};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, RwLock, Weak};

// how often agents' transcripts are read for what they read with their own tools
const INSPECT_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

// `inspect`: read agents' transcripts for what they read with their own tools, as the plugin
// does - a test that holds it reads none
pub fn handler(inspect: bool) -> Handler {
    let served: Arc<RwLock<Option<Arc<RwLock<Live>>>>> = Arc::default();
    Arc::new(move |method: &str, params: Value| {
        if method == ccc_plugin::HELLO {
            let root = PathBuf::from(params["root"].as_str().ok_or_else(|| Fault::new(400, "missing `root`"))?);
            let html = params["html"].as_bool().unwrap_or(true);
            let live = Live::build(&root, html).map_err(|e| Fault::new(500, format!("reading {}: {e:#}", root.display())))?;
            let live = Arc::new(RwLock::new(live));
            if inspect {
                spawn_inspector(Arc::downgrade(&live));
            }
            *served.write().unwrap_or_else(|p| p.into_inner()) = Some(live);
            return Ok(json!({}));
        }
        let live = served
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| Fault::new(503, "the vis plugin was not told which project it serves"))?;
        if method == "rescanned" {
            live::rescan(&live, params["gen"].as_u64());
            return Ok(Value::Null);
        }
        let live = live.read().unwrap_or_else(|p| p.into_inner());
        match method {
            "steps" => {
                let activity: Vec<edit::Activity> =
                    serde_json::from_value(params["activity"].clone()).map_err(|e| Fault::new(400, format!("`activity`: {e}")))?;
                live.steps(params["tool"].as_str().unwrap_or_default(), activity);
                Ok(Value::Null)
            }
            "look" => {
                let sites: Vec<(String, usize, bool)> = serde_json::from_value(params["sites"].clone()).unwrap_or_default();
                let why = params["why"].as_str().filter(|w| !w.trim().is_empty()).map(str::to_string);
                live.timeline_look(params["tool"].as_str().unwrap_or_default(), params["what"].as_str().unwrap_or_default(), &sites, why);
                Ok(Value::Null)
            }
            "open" => Ok(json!({ "open": live.timeline().open() })),
            "page" => {
                let req: Request = serde_json::from_value(params).map_err(|e| Fault::new(400, format!("not a page request: {e}")))?;
                Ok(page(&live, &req).to_value())
            }
            "draw" => {
                // texts the replay could not open leave the step undrawn
                let files: Option<Vec<edit::FileText>> = serde_json::from_value(params["files"].clone()).ok().flatten();
                Ok(live.draw(params["event"].clone(), files))
            }
            _ => Err(Fault::new(404, format!("the vis plugin has no `{method}`"))),
        }
    })
}

// what agents read with their own tools lands on the timeline as they read it - until the
// project is let go of
fn spawn_inspector(live: Weak<RwLock<Live>>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(INSPECT_EVERY);
        let Some(live) = live.upgrade() else { return };
        live.read().unwrap_or_else(|p| p.into_inner()).timeline_inspects();
    });
}

// A page under `/vis`, from the visualiser's own map and timeline. A saved replay's steps
// and the narration voice are the replay plugin's, which the server hands those to.
fn page(live: &Live, req: &Request) -> Page {
    match (req.method.as_str(), req.path.as_str()) {
        // the server keeps the page back itself under `--no-html`
        ("GET", "/vis") => Page::html(vis::page(&live.root_label)),
        ("GET", "/vis.json") => Page::json(live.vis_model().overview().clone()),
        // the edit timeline: steps after `since`, without their snapshots
        ("GET", "/vis/events") => Page::json(live.timeline_since(req.get("since").and_then(|s| s.parse().ok()).unwrap_or(0))),
        // the timeline's steps grouped by the ask behind each, or by hand
        ("GET", "/vis/asks") => Page::json(live.timeline_asks()),
        ("GET", "/vis/event") => match req.get("seq").and_then(|s| s.parse().ok()) {
            None => Page::error(400, "missing ?seq=<n>"),
            Some(seq) => match live.timeline_step(seq) {
                Some(v) => Page::json(v),
                None => Page::error(404, format!("no step {seq} on the timeline - it keeps the last {TIMELINE_STEPS}")),
            },
        },
        ("GET", "/vis/code") => match req.get("file") {
            None => Page::error(400, "missing ?file=<path>"),
            Some(file) => match live.vis_model().code(&live.caches, file) {
                Ok(v) => Page::json(v),
                Err(e) => Page::error(404, e),
            },
        },
        ("GET", "/vis/flow") => match (req.get("file"), req.get("line").and_then(|l| l.parse().ok())) {
            (Some(file), Some(line)) => match live.vis_model().flow(&live.caches, &live.root, file, line, req.get("name")) {
                Ok(v) => Page::json(v),
                Err(e) => Page::error(404, e),
            },
            _ => Page::error(400, "missing ?file=<path>&line=<n>"),
        },
        (m, p) => Page::error(404, format!("no route {m} {p} in the visualiser")),
    }
}
