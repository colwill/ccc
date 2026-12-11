pub mod commands;
pub mod cover;
pub mod coverage;
pub mod graph;
pub mod manifest;
pub mod observed;
pub mod probe;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_contracts::contracts;
use ccc_core::{config, fetch, par, paths};
use ccc_lang::{conventions, extract, languages, model, ty};
use ccc_map::scan;
