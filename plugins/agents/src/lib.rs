pub mod extension;
pub mod inspect;
pub mod pr_summary;
pub mod search;
pub mod violations;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_core::paths;
use ccc_lang::model;
use ccc_prompts::prompts;
// only inspect's tests build a map
#[cfg(test)]
use ccc_map::scan;
