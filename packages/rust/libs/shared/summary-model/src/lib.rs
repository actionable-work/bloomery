//! Reviewed baseline values and paths.
use std::collections::BTreeMap;

pub const EVALUATION_SUMMARY: &str = ".bloomery/eval-cost-summary.toml";

#[derive(Debug)]
pub struct ValidatedHealthBaseline {
    pub crates: BTreeMap<String, Option<u16>>,
    pub workspace_score_hundredths: Option<u16>,
}

#[derive(Clone, Default, PartialEq)]
pub struct DurationBaseline {
    pub accepted: BTreeMap<String, u64>,
}
