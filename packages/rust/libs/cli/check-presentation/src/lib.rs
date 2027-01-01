//! Human and machine presentation of check results.
pub mod progress;

use bloomery_check_model::RunStatus;

pub trait RunStatusExt {
    fn envelope_status(self) -> bloomery_cli_output::Status;
    fn outcome_status(self) -> bloomery_cli_output::OutcomeStatus;
}

impl RunStatusExt for RunStatus {
    /// JSON envelope status for a run ending with this status.
    fn envelope_status(self) -> bloomery_cli_output::Status {
        match self {
            RunStatus::Passed => bloomery_cli_output::Status::Succeeded,
            RunStatus::Failed => bloomery_cli_output::Status::Failed,
            RunStatus::Error => bloomery_cli_output::Status::Error,
            RunStatus::Interrupted => bloomery_cli_output::Status::Interrupted,
        }
    }

    /// Human outcome marker: errors read as failures, interruptions as skips.
    fn outcome_status(self) -> bloomery_cli_output::OutcomeStatus {
        match self {
            RunStatus::Passed => bloomery_cli_output::OutcomeStatus::Passed,
            RunStatus::Failed | RunStatus::Error => bloomery_cli_output::OutcomeStatus::Failed,
            RunStatus::Interrupted => bloomery_cli_output::OutcomeStatus::Skipped,
        }
    }
}
