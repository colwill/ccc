pub mod extension;
pub mod replay;
pub mod runccc;
pub mod voice;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_prompts::prompts;
use ccc_core::{config, git, platform};
use ccc_security::secrets;
