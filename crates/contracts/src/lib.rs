pub mod contracts;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_core::{config, paths};
use ccc_lang::{extract, languages, model, ty};
use ccc_map::scan;
