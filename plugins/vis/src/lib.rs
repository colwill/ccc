pub mod extension;
mod live;
pub mod vis;

pub use live::{BY_HAND, ELSEWHERE};

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_agents::inspect;
use ccc_contracts::contracts;
use ccc_core::{config, git, paths};
// an edit step, the line diff it is drawn with, and the ledger every edit plugin appends to -
// the default build's, so drawing one needs no edit plugin
mod edit {
    pub use ccc_core::step::{keeps_texts, Activity, FileText};
    pub use ccc_core::textdiff::{hunks, unified, Hunk};
    pub use ccc_prompts::ledger::{ledger_len, ledger_since, LedgerLine};
}
use ccc_insights::insights;
use ccc_lang::{conventions, extract, languages, model};
use ccc_map::{render, scan};
use ccc_prompts::prompts;
