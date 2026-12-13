pub mod changes;
pub mod html;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_prompts::prompts;
use ccc_contracts::contracts;
use ccc_core::{config, diff, exclude, git, par, paths};
use ccc_coverage::{commands, cover, coverage, graph, manifest, observed};
use ccc_deps::deps;
use ccc_lang::{conventions, extract, languages, model};
use ccc_map::scan;
use ccc_security::secrets;
use ccc_telemetry::telemetry;
