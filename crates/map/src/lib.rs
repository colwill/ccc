pub mod naming;
pub mod parse_cache;
pub mod render;
pub mod scan;
pub mod tokenize;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_core::platform;
use ccc_lang::{extract, languages, model};
