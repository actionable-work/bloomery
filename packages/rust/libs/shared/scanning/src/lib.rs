//! Static discovery and source analysis compatibility exports.
pub use bloomery_evidence::*;
pub use bloomery_health_metrics::{
    CompactHealthCrateMetrics, HealthCallable, HealthCrateMetrics, HealthMetrics,
    HealthSourceCrate, HealthTarget, HealthToken, IndexedHealthCrateMetrics, OpaqueSource,
    analyze_code_health, analyze_compact_code_health, analyze_indexed_code_health,
    plan as plan_health, plan_indexed as plan_indexed_health,
};
pub use bloomery_lint_scanning::{find_clippy_suppressions, plan_clippy, slow_tests};
pub use slow_tests::{plan_tests, plan_waits};
