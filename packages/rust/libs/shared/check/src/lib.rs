//! Static analysis entry points shared by the command and library consumers.
pub use bloomery_clippy_check as clippy;
pub use bloomery_health_scoring as health;
pub use bloomery_nix_cutoff::cutoff;
pub use bloomery_slow_check as slow_tests;
pub use bloomery_traceability::{
    PlannedCheck, RunningEvidence, quality, report, run, run_with_session, scan_for_plan,
    validate_evidence,
};

pub use bloomery_cargo_metadata::CargoDiscovery;
pub use bloomery_scanning::find_clippy_suppressions;
pub use bloomery_scanning::{
    AnalysisPlan, AnalysisSession, RustWorkers, plan_clippy, plan_evidence, plan_health,
    plan_tests, plan_waits,
};
pub use bloomery_scanning::{
    CompactHealthCrateMetrics, HealthCrateMetrics, HealthSourceCrate, HealthTarget,
    IndexedHealthCrateMetrics, analyze_code_health as analyze_health,
    analyze_compact_code_health as analyze_compact_health,
    analyze_indexed_code_health as analyze_indexed_health, plan_indexed_health,
};
