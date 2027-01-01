use bloomery_model::{Context, Diagnostic, Evidence, sort_diagnostics};
use bloomery_scanning::scan_all_with_session;
use std::collections::BTreeMap;

pub mod clippy;
pub use bloomery_nix_cutoff::cutoff;
pub mod health;
pub mod quality;
pub mod report;
pub mod slow_tests;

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

pub fn run(context: &Context) -> Result<(), Vec<Diagnostic>> {
    run_with_session(context, &AnalysisSession::new())
}

/// Run traceability with the Rust source ingestion cache shared by other
/// consumers in the same check command.
pub fn run_with_session(
    context: &Context,
    session: &AnalysisSession,
) -> Result<(), Vec<Diagnostic>> {
    let discovery = scan_all_with_session(context, session)?;
    let mut diagnostics = validate_references(context, &discovery.evidence)
        .err()
        .unwrap_or_default();
    match quality::assess(
        context,
        &discovery,
        &bloomery_workspace::source::FilesystemTree::new(&context.root),
        true,
    ) {
        Ok(assessment) => diagnostics.extend(assessment.diagnostics),
        Err(error) => diagnostics.push(error),
    }
    validation_result(diagnostics)
}

/// Validate static references against repository specifications. Does not run tests.
pub fn validate_evidence(
    context: &Context,
    discovery: &bloomery_scanning::ScanOutput,
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = validate_references(context, &discovery.evidence)
        .err()
        .unwrap_or_default();
    match quality::assess_links(context, discovery, true) {
        Ok(assessment) => diagnostics.extend(assessment.diagnostics),
        Err(error) => diagnostics.push(error),
    }
    validation_result(diagnostics)
}

pub(crate) fn validate_references(
    context: &Context,
    evidence: &[Evidence],
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    let mut declared = BTreeMap::new();
    for (area, feature, requirement) in context.requirements() {
        declared.insert(requirement.entry.id.clone(), (area, feature, requirement));
    }
    let mut references = BTreeMap::new();
    for item in evidence {
        references
            .entry(item.id.clone())
            .or_insert_with(Vec::new)
            .push(item);
    }
    for (id, items) in &references {
        let Some((_, _, requirement)) = declared.get(id) else {
            for item in items {
                diagnostics.push(
                    bloomery_model::Diagnostic::new(
                        "OrphanTestReference",
                        format!(
                            "{} scanner references unknown requirement ID '{id}'",
                            item.scanner
                        ),
                    )
                    .at_location(item.location.clone()),
                );
            }
            continue;
        };
        if requirement.entry.manual {
            for item in items {
                diagnostics.push(
                    bloomery_model::Diagnostic::new(
                        "IllegalManualAutomation",
                        format!("Manual requirement '{id}' is referenced by automated evidence"),
                    )
                    .at_location(item.location.clone())
                    .note(format!(
                        "Requirement is declared at {}:{}",
                        requirement
                            .path
                            .strip_prefix(&context.root)
                            .unwrap_or(&requirement.path)
                            .display(),
                        requirement.line
                    )),
                );
            }
        }
    }
    for (area, feature, requirement) in context.requirements() {
        if !requirement.entry.manual && !references.contains_key(&requirement.entry.id) {
            diagnostics.push(
                bloomery_model::Diagnostic::new(
                    "MissingAutomatedTest",
                    format!(
                        "Automated requirement '{}' has no linked tests",
                        requirement.entry.id
                    ),
                )
                .at(requirement.path.clone(), Some(requirement.line))
                .note(format!("Owner: {}/{}", area.id, feature.id)),
            );
        }
    }
    validation_result(diagnostics)
}

fn validation_result(mut diagnostics: Vec<Diagnostic>) -> Result<(), Vec<Diagnostic>> {
    sort_diagnostics(&mut diagnostics);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}
