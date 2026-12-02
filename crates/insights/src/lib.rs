pub mod insights;

// borrowed modules, kept at the crate root so `crate::<module>::` paths read as they did in one crate
use ccc_changes::changes;
use ccc_contracts::contracts;
use ccc_core::{par, paths};
use ccc_coverage::{coverage, graph, observed};
use ccc_lang::{conventions, model};
use ccc_map::{render, scan};
