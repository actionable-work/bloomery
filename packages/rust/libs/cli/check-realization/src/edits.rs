//! Keep verdicts from describing other content than the workspace holds.
use bloomery_check_catalog::catalog::NixBackend;
use bloomery_check_support::model::{CheckRecord, EVALUATION_SUMMARY, Notice, Outcome};
use std::collections::{BTreeMap, BTreeSet};

/// Whether the workspace still holds what evaluation read for the Nix checks.
pub struct Edits<'a> {
    selected: &'a BTreeSet<String>,
    message: Option<String>,
}

impl<'a> Edits<'a> {
    /// Look before the run writes any summary of its own.
    pub fn since_planning(
        backend: &dyn NixBackend,
        selected: &'a BTreeSet<String>,
        init_eval_costs: bool,
    ) -> Self {
        // This run writes the allowances it is initializing.
        let written = [EVALUATION_SUMMARY];
        let ignored = &written[..usize::from(init_eval_costs)];
        let judged = selected.iter().any(|id| id.starts_with("nix:"));
        Self {
            selected,
            message: judged.then(|| backend.source_edited(ignored)).flatten(),
        }
    }

    /// Verdicts about content the workspace no longer holds are not passes.
    pub fn discard(
        self,
        outcomes: &mut BTreeMap<String, CheckRecord>,
        operational_error: &mut Option<String>,
    ) {
        let Some(message) = self.message else { return };
        for id in self.selected.iter().filter(|id| id.starts_with("nix:")) {
            if let Some(record) = outcomes.get_mut(id).filter(|r| r.outcome.passed()) {
                record.outcome = Outcome::NotRun;
            }
        }
        operational_error.get_or_insert(message);
    }
}

/// Why the run evaluated the workspace in place.
pub fn snapshot_notice(backend: &dyn NixBackend) -> Option<Notice> {
    backend.source_notice().map(|message| Notice {
        code: "SourceSnapshotUnavailable".to_owned(),
        message,
    })
}
