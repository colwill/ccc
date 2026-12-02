pub mod telemetry;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_core::git;
use ccc_lang::{conventions, languages, syntax};
