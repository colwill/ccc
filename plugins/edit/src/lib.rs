pub mod edit;
pub mod extension;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_core::git;
use ccc_lang::{languages, model};
use ccc_map::scan;
