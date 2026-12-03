use crate::{Fault, Info, INFO_FLAG, SERVE_FLAG};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

// what a plugin answers a host's call with
pub type Handler = Arc<dyn Fn(&str, Value) -> Result<Value, Fault> + Send + Sync>;

// The flags `ccc` takes before any command, handed on to the plugin that runs one - a plugin's
// command line flattens these in, and one that reads the map applies them.
#[derive(clap::Args, Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Globals {
    // read every `ccc:skip` as an ordinary comment
    #[arg(long, global = true, hide = true)]
    pub ignore_skip: bool,
    // parse every file afresh rather than reading back an earlier run's parse
    #[arg(long, global = true, hide = true)]
    pub no_parse_cache: bool,
    // read `ccc-observed/1` records from here too
    #[arg(long, global = true, hide = true, value_name = "SRC")]
    pub observed: Vec<String>,
}

impl Globals {
    // the flags again, as ccc hands them on
    pub fn args(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ignore_skip {
            out.push("--ignore-skip".into());
        }
        if self.no_parse_cache {
            out.push("--no-parse-cache".into());
        }
        for o in &self.observed {
            out.extend(["--observed".into(), o.clone()]);
        }
        out
    }
}

// A plugin's `main`. `handler` answers a host's calls - none for a plugin that only adds
// commands - and `cli` runs its command line.
pub fn main(info: Info, handler: Option<Handler>, cli: impl FnOnce() -> ExitCode) -> ExitCode {
    match std::env::args_os().nth(1).as_ref().and_then(|a| a.to_str()) {
        Some(INFO_FLAG) => {
            println!("{}", serde_json::to_string(&info).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Some(SERVE_FLAG) => match handler {
            Some(h) => {
                serve(h);
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("ccc-{}: this plugin adds commands only - there is nothing for a host to call", info.name);
                ExitCode::FAILURE
            }
        },
        _ => cli(),
    }
}

// a host's calls answered until it closes stdin - each on its own thread, the answers in the order they finish
pub fn serve(handler: Handler) {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let mut running = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let method = req.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let params = req.get("params").cloned().unwrap_or(Value::Null);
        let id = req.get("id").and_then(Value::as_u64);
        let (h, out) = (handler.clone(), out.clone());
        running.push(std::thread::spawn(move || {
            let answer = std::panic::catch_unwind(AssertUnwindSafe(|| h(&method, params)))
                .unwrap_or_else(|_| Err(Fault::new(500, format!("`{method}` stopped part way - the plugin panicked"))));
            // a notice is not answered
            let Some(id) = id else { return };
            let line = match answer {
                Ok(v) => json!({"id": id, "result": v}),
                Err(f) => json!({"id": id, "error": f}),
            };
            let mut o = out.lock().unwrap_or_else(|p| p.into_inner());
            let _ = writeln!(o, "{line}");
            let _ = o.flush();
        }));
        running.retain(|t| !t.is_finished());
    }
    for t in running {
        let _ = t.join();
    }
}

// a parameter a call must carry, as text
pub fn text_param<'v>(params: &'v Value, key: &str) -> Result<&'v str, Fault> {
    params.get(key).and_then(Value::as_str).ok_or_else(|| Fault::new(400, format!("missing `{key}`")))
}
