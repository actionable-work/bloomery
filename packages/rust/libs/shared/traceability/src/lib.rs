use bloomery_evidence::{RustCondition, ScanOutput, scan_with_harness};
use bloomery_model::{Context, Diagnostic, Evidence, sort_diagnostics};
use std::collections::BTreeMap;

use bloomery_evidence::AnalysisSession;
pub mod quality;
pub mod report;
mod running;
pub use running::{PlannedCheck, RunningEvidence};

pub fn run(context: &Context) -> Result<(), Vec<Diagnostic>> {
    run_with_session(context, &AnalysisSession::new())
}

/// Run traceability with the Rust source ingestion cache shared by other
/// consumers in the same check command.
pub fn run_with_session(
    context: &Context,
    session: &AnalysisSession,
) -> Result<(), Vec<Diagnostic>> {
    scan_validated(context, session, None).map(|_| ())
}

pub fn scan_for_plan(
    context: &Context,
    session: &AnalysisSession,
) -> Result<RunningEvidence, Vec<Diagnostic>> {
    let mut missing = BTreeMap::new();
    let discovery = scan_validated(context, session, Some(&mut missing))?;
    RunningEvidence::collect(context, discovery, missing)
}

fn scan_validated(
    context: &Context,
    session: &AnalysisSession,
    missing: Option<&mut BTreeMap<String, Diagnostic>>,
) -> Result<(ScanOutput, Vec<RustCondition>), Vec<Diagnostic>> {
    let (discovery, harness) = scan_with_harness(context, session)?;
    let mut diagnostics = check_references(context, &discovery.evidence, missing)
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
    validation_result(diagnostics)?;
    Ok((discovery, harness))
}

/// Validate static references against repository specifications. Does not run tests.
pub fn validate_evidence(
    context: &Context,
    discovery: &bloomery_evidence::ScanOutput,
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
    check_references(context, evidence, None)
}

fn check_references(
    context: &Context,
    evidence: &[Evidence],
    mut deferred: Option<&mut BTreeMap<String, Diagnostic>>,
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
        if requirement.entry.planned {
            for item in items {
                diagnostics.push(
                    Diagnostic::new(
                        "PlannedAutomation",
                        format!("Requirement '{id}' has evidence, remove `planned`"),
                    )
                    .at_location(item.location.clone()),
                );
            }
        }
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
        if !requirement.entry.manual
            && !requirement.entry.planned
            && !references.contains_key(&requirement.entry.id)
        {
            let diagnostic = bloomery_model::Diagnostic::new(
                "MissingAutomatedTest",
                format!(
                    "Automated requirement '{}' has no linked tests",
                    requirement.entry.id
                ),
            )
            .at(requirement.path.clone(), Some(requirement.line))
            .note(format!("Owner: {}/{}", area.id, feature.id));
            if let Some(missing) = deferred.as_mut() {
                missing.insert(requirement.entry.id.clone(), diagnostic);
            } else {
                diagnostics.push(diagnostic);
            }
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
