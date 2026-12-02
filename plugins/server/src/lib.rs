pub mod instance;
pub mod serve;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_prompts::prompts;
use ccc_changes::changes;
use ccc_contracts::contracts;
use ccc_core::platform;
use ccc_deps::{audit, deps};
use ccc_insights::insights;
use ccc_lang::{extract, model};
use ccc_map::{render, scan};
use ccc_security::sast;
