//! Source projections for Clippy suppressions and waits.
mod clippy;
pub mod ignored;
pub mod slow_tests;
use analysis::ParsedRustFile;
pub use bloomery_test_syntax::{AnalysisPlan, AnalysisSession};
use bloomery_test_syntax::{analysis, module_tree};
pub use clippy::{find_clippy_suppressions, plan as plan_clippy};
use module_tree::prepare_facts;

#[cfg(test)]
mod tree_tests;
