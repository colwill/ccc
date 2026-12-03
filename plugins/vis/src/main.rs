use ccc_plugin::{Globals, Handler, Info};
use ccc_vis::extension;
use std::process::ExitCode;
use std::sync::Arc;

fn info() -> Info {
    Info {
        name: "vis".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api: ccc_plugin::API,
        description: "the architecture visualiser and its edit timeline, at /vis on `ccc run`".into(),
        commands: vec![],
        requires: vec!["server".into()],
    }
}

// the flags ccc took, applied before the project is read, so this map agrees with the server's
fn apply(g: &Globals) {
    ccc_lang::extract::ignore_skips(g.ignore_skip);
    if !g.no_parse_cache {
        ccc_map::parse_cache::enable();
    }
}

fn main() -> ExitCode {
    let inner = extension::handler(true);
    let handler: Handler = Arc::new(move |method: &str, params: serde_json::Value| {
        if method == ccc_plugin::HELLO {
            apply(&serde_json::from_value(params["globals"].clone()).unwrap_or_default());
        }
        inner(method, params)
    });
    ccc_plugin::serve::main(info(), Some(handler), || {
        eprintln!("ccc-vis adds the visualiser to `ccc run` and has no command of its own");
        ExitCode::FAILURE
    })
}
