//! The scan and planner finish in either order. The second worker assesses
//! the evidence without waiting for realization or blocking the first worker.
use super::{Diagnostic, PlannedCatalog, PreparedCheckRun};
use bloomery_check::{PlannedCheck, RunningEvidence};
use std::sync::OnceLock;

/// Check name, referenced IDs and crates whose ignored tests it runs.
type Plan = Vec<(String, Vec<String>, Vec<(String, String, String)>)>;
type Review = (Vec<Diagnostic>, Vec<Diagnostic>);

#[derive(Default)]
pub(super) struct EvidenceReview {
    pub(super) source: OnceLock<RunningEvidence>,
    plan: OnceLock<Plan>,
    pub(super) result: OnceLock<Review>,
}

use super::super::model::Notice;
use super::{InitialReduction, InitialState};

impl PreparedCheckRun {
    pub(super) fn evidence_notices(
        &self,
        planned: &PlannedCatalog,
        reduction: &mut InitialReduction,
    ) -> Vec<Notice> {
        let mut notices = planned.notices.clone();
        if self.selection.partial {
            notices.push(Notice {
                code: "EvidenceNotEvaluated".into(),
                message: "Running evidence not evaluated for partial selection".into(),
            });
            return notices;
        }
        // A full selection can contain no Nix checks at all.
        self.record_plan(planned);
        if let Some((messages, errors)) = self.evidence.result.get() {
            notices.extend(messages.iter().map(|notice| Notice {
                code: notice.code.clone(),
                message: notice.message.clone(),
            }));
            if !errors.is_empty() {
                reduction.states.insert(
                    "static:traceability".into(),
                    InitialState::StaticFailed(errors.clone()),
                );
            }
        }
        notices
    }

    pub(super) fn record_plan(&self, planned: &PlannedCatalog) -> bool {
        if self.selection.partial || !self.selected.contains("static:traceability") {
            return false;
        }
        self.evidence.plan.get_or_init(|| {
            planned
                .plans
                .values()
                .filter(|p| p.derivation.is_some() && p.eval_error.is_none())
                .flat_map(|p| {
                    let prefix = p.attribute.strip_suffix(":checks").unwrap_or(&p.attribute);
                    let own = (
                        p.attribute.clone(),
                        p.evidence.clone(),
                        p.runs_ignored.clone(),
                    );
                    std::iter::once(own).chain(
                        p.nested_tests
                            .iter()
                            .map(move |name| (format!("{prefix}:{name}"), Vec::new(), Vec::new())),
                    )
                })
                .collect()
        });
        self.review_evidence().is_err()
    }

    pub(super) fn review_evidence(&self) -> Result<(), Vec<Diagnostic>> {
        let Some(source) = self.evidence.source.get() else {
            return Ok(());
        };
        let Some(plan) = self.evidence.plan.get() else {
            return Ok(());
        };
        let (_, errors) = self.evidence.result.get_or_init(|| {
            let system = self.selection.systems.first().map_or("", String::as_str);
            source.assess(
                system,
                plan.iter()
                    .map(|(name, references, runs_ignored)| PlannedCheck {
                        name,
                        references,
                        runs_ignored,
                    }),
            )
        });
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.clone())
        }
    }
}
