pub use bloomery_nix::{EvalCost, valid_system_name, visit_evaluation_inputs};
use std::collections::BTreeMap;

pub const OUTPUT_BYTE_LIMIT: usize = 8 * 1024;
pub const FAILURE_PAGE_LIMIT: usize = bloomery_cli_types::DEFAULT_PAGE_LIMIT;
pub const DISPLAY_RECORD_BYTE_LIMIT: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    CachedByOutput,
    Passed,
    Failed,
    Blocked,
    Canceled,
    NotRun,
}

impl Outcome {
    pub fn passed(self) -> bool {
        matches!(self, Self::Passed | Self::CachedByOutput)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CachedByOutput => "cached_by_output",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Canceled => "canceled",
            Self::NotRun => "not_run",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "cached_by_output" => Some(Self::CachedByOutput),
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "blocked" => Some(Self::Blocked),
            "canceled" => Some(Self::Canceled),
            "not_run" => Some(Self::NotRun),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunStatus {
    #[default]
    Passed,
    Failed,
    Error,
    Interrupted,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
        }
    }

    /// Process exit code for a run ending with this status.
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::Failed => 1,
            Self::Error => 2,
            Self::Interrupted => 130,
        }
    }

    /// JSON envelope status for a run ending with this status.
    pub fn envelope_status(self) -> bloomery_cli_output::Status {
        match self {
            Self::Passed => bloomery_cli_output::Status::Succeeded,
            Self::Failed => bloomery_cli_output::Status::Failed,
            Self::Error => bloomery_cli_output::Status::Error,
            Self::Interrupted => bloomery_cli_output::Status::Interrupted,
        }
    }

    /// Human outcome marker: errors read as failures, interruptions as skips.
    pub fn outcome_status(self) -> bloomery_cli_output::OutcomeStatus {
        match self {
            Self::Passed => bloomery_cli_output::OutcomeStatus::Passed,
            Self::Failed | Self::Error => bloomery_cli_output::OutcomeStatus::Failed,
            Self::Interrupted => bloomery_cli_output::OutcomeStatus::Skipped,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "error" => Some(Self::Error),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureLocation {
    pub path: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureRecord {
    pub id: String,
    pub check: String,
    pub code: String,
    pub subject: Option<String>,
    pub location: Option<FailureLocation>,
    pub message: String,
    pub notes: Vec<String>,
    pub log: Option<String>,
    pub nix_log: Option<String>,
    pub focus_tail: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureDraft {
    pub check: String,
    pub code: String,
    pub subject: Option<String>,
    pub location: Option<FailureLocation>,
    pub message: String,
    pub notes: Vec<String>,
    pub log: Option<String>,
    pub nix_log: Option<String>,
    pub focus_tail: bool,
    pub occurrence: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildTiming {
    pub build_outcome: Outcome,
    pub derivation: Option<String>,
    pub started_ms: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRecord {
    pub timing: Option<BuildTiming>,
    pub id: String,
    pub outcome: Outcome,
    pub blocked_by: Option<String>,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSelection {
    pub selectors: Vec<String>,
    pub systems: Vec<String>,
    pub selected_checks: Vec<String>,
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Write,
    NoWrite,
}

impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::NoWrite => "no-write",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "write" => Some(Self::Write),
            "no-write" => Some(Self::NoWrite),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub id: String,
    pub root: String,
    pub started_at: u64,
    pub total_ms: u64,
    /// Cumulative milliseconds the run waited, by kind (`lease:<kind>`, `lookup`).
    pub wait_ms: BTreeMap<String, u64>,
    pub completed_at: u64,
    pub source_revision: Option<String>,
    pub source_dirty: Option<bool>,
    pub status: RunStatus,
    pub mode: RunMode,
    pub health_baseline_path: Option<String>,
    pub health_baseline_refreshed: bool,
    pub selection: RunSelection,
    pub outcomes: Vec<CheckRecord>,
    pub failures: Vec<FailureRecord>,
    pub notices: Vec<Notice>,
}

impl RunRecord {
    pub fn reused(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|r| r.outcome == Outcome::CachedByOutput)
            .count()
    }

    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for outcome in &self.outcomes {
            let name = if outcome.outcome.passed() {
                "passed"
            } else {
                outcome.outcome.as_str()
            };
            *counts.entry(name).or_insert(0) += 1;
        }
        counts
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageWindow {
    pub offset: usize,
    pub end: usize,
    pub next: Option<usize>,
}

pub fn page_window(total: usize, requested_offset: usize, limit: usize) -> PageWindow {
    let offset = requested_offset.min(total);
    let end = offset.saturating_add(limit).min(total);
    PageWindow {
        offset,
        end,
        next: (end < total).then_some(end),
    }
}

pub fn truncate_utf8(value: &str, maximum_bytes: usize) -> (String, bool) {
    if value.len() <= maximum_bytes {
        return (value.to_owned(), false);
    }
    if maximum_bytes == 0 {
        return (String::new(), true);
    }
    let marker = "…";
    if maximum_bytes < marker.len() {
        return (".".repeat(maximum_bytes), true);
    }

    let mut end = maximum_bytes - marker.len();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}{marker}", &value[..end]), true)
}

pub struct DurationMeasurement {
    pub subject: String,
    pub ms: u64,
    pub limit: u64,
    pub location: Option<FailureLocation>,
    pub exempt: bool,
}

pub struct DurationReview<'a> {
    pub percent: u64,
    pub margin: u64,
    pub multiplier: u64,
    pub adopt: bool,
    pub accepted: &'a mut BTreeMap<String, u64>,
    pub failures: &'a mut Vec<FailureDraft>,
}

/// Explicit adoption is available only for unlisted metrics.
pub enum BudgetDecision {
    WithinLimit,
    Adopt,
    WithinMargin,
    Exceeded(u128),
}

pub fn budget_decision(
    value: u64,
    limit: u64,
    baseline: Option<u64>,
    adopt: bool,
    percent: u64,
    absolute: u64,
) -> BudgetDecision {
    if value <= limit {
        return BudgetDecision::WithinLimit;
    }
    if adopt {
        return BudgetDecision::Adopt;
    }
    let reference = baseline.unwrap_or(limit).max(limit);
    let margin = (u128::from(reference) * u128::from(percent) / 100).max(u128::from(absolute));
    if u128::from(value) <= u128::from(reference) + margin {
        BudgetDecision::WithinMargin
    } else {
        BudgetDecision::Exceeded(margin)
    }
}

impl DurationReview<'_> {
    pub fn measure(&mut self, check: &str, sample: DurationMeasurement) {
        let DurationMeasurement {
            subject,
            ms,
            limit,
            location,
            exempt,
        } = sample;
        let key = format!("{check} {subject}");
        let baseline = self.accepted.get(&key).copied();
        if exempt {
            return;
        }
        let cpu = subject.ends_with(" binary cpu");
        let reference = if cpu {
            baseline.unwrap_or(limit).max(limit)
        } else {
            limit
        };
        let margin =
            (u128::from(reference) * u128::from(self.percent) / 100).max(self.margin.into());
        let ceiling = if cpu {
            u128::from(reference) + margin
        } else {
            baseline
                .map(u128::from)
                .unwrap_or(u128::from(reference) + margin)
                .saturating_mul(self.multiplier.into())
        };
        if u128::from(ms) <= ceiling {
            return;
        }
        if self.adopt && baseline.is_none() {
            self.accepted.insert(key, ms);
            return;
        }
        let baseline = baseline.map_or_else(|| "none".into(), |ms| format!("{ms} ms"));
        let mut failure = finding(
            check,
            "DurationBudgetExceeded",
            &subject,
            format!(
                "{subject} took {ms} ms (limit {limit} ms, baseline {baseline}, margin {margin} ms, ceiling {ceiling} ms)"
            ),
        );
        failure.location = location;
        failure.notes = vec![
            "1. Inject or pause a clock instead of sleeping.".into(),
            "2. Shrink fixtures.".into(),
            "3. Split tests proving several requirements so parts run in parallel.".into(),
            "4. Share expensive setup.".into(),
            "5. Only then use a slow exception with a reason for an individual test. Aggregate budgets still apply.".into(),
        ];
        self.failures.push(failure);
    }
}

pub fn check_duration_warning(
    id: &str,
    ms: u64,
    limit: u64,
    percent: u64,
    margin: u64,
) -> Option<Notice> {
    match budget_decision(ms, limit, None, false, percent, margin) {
        BudgetDecision::Exceeded(_) => Some(Notice {
            code: "CheckDurationWarning".into(),
            message: format!("{id} took {ms} ms (checkMs {limit})"),
        }),
        _ => None,
    }
}

pub fn evaluation_finding(
    id: &str,
    comparisons: &[String],
    cpu: u64,
    percent: u64,
) -> Option<FailureDraft> {
    let message = format!(
        "{id}: {}, CPU {cpu} ms, allowed baseline growth {}%",
        comparisons.join(", "),
        percent
    );
    let mut failure = finding(id, "EvalCostBudgetExceeded", "Nix evaluation", message);
    failure.notes = vec![
                "1. Use lib.evalModules with only the module under test and option stubs instead of nixos/lib/eval-config.nix or nixosSystem per case.".into(),
                "2. Share one evaluation across cases and test many assertions against it.".into(),
                "3. Render cheap JSON inputs during evaluation and assert in the builder at build time.".into(),
                "4. Make the check opt-in by removing it from the default selection.".into(),
                format!("5. Only then review and accept the excess in {EVALUATION_SUMMARY} under checks[{id:?}].accepted."),
            ];
    Some(failure)
}

pub const LEGACY_CHECK_ATTRIBUTE: &str = "bloomery:check";

pub fn uncached_notice(system: &str, record: &str) -> Notice {
    Notice {
        code: "UncachedBloomeryRecord".into(),
        message: format!(
            "Reading the {system} {record} without the Nix evaluation cache can slow planning. Re-export bloomeryStrictCatalog, bloomeryStrictPlan and bloomeryExemptPlan from the Bloomery flake outputs."
        ),
    }
}

/// Notice that a system's legacy recursive check output was excluded.
pub fn legacy_check_notice(system: &str) -> Notice {
    Notice {
        code: "LegacyRecursiveCheckExcluded".to_owned(),
        message: format!(
            "excluded legacy recursive check output for {system}: {LEGACY_CHECK_ATTRIBUTE}"
        ),
    }
}

/// Order notices by message and drop exact repeats.
pub fn normalize_notices(notices: &mut Vec<Notice>) {
    notices.sort_by(|left, right| left.message.cmp(&right.message));
    notices.dedup_by(|left, right| left.code == right.code && left.message == right.message);
}

pub const EVALUATION_SUMMARY: &str = ".bloomery/eval-cost-summary.toml";

pub fn finding(check: &str, code: &str, subject: &str, message: String) -> FailureDraft {
    FailureDraft {
        check: check.into(),
        code: code.into(),
        subject: Some(subject.into()),
        message,
        location: None,
        notes: Vec::new(),
        log: None,
        nix_log: None,
        focus_tail: false,
        occurrence: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{page_window, truncate_utf8, valid_system_name};

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-052"))]
    fn absolute_margin_protects_short_baselines() {
        let mut failures = Vec::new();
        let mut accepted = std::collections::BTreeMap::new();
        let mut review = super::DurationReview {
            percent: 50,
            margin: 2000,
            multiplier: 1,
            adopt: false,
            accepted: &mut accepted,
            failures: &mut failures,
        };
        for ms in [3000, 3001] {
            review.measure(
                "check",
                super::DurationMeasurement {
                    subject: "short".into(),
                    ms,
                    limit: 1000,
                    location: None,
                    exempt: false,
                },
            );
        }
        assert_eq!(failures.len(), 1);
        assert!(failures[0].message.contains("3001 ms"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-039"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DURATION-052"))]
    fn accepted_wall_time_is_multiplied_once() {
        let mut failures = Vec::new();
        let mut accepted = std::collections::BTreeMap::from([("check case".into(), 6000)]);
        let mut review = super::DurationReview {
            percent: 50,
            margin: 2000,
            multiplier: 3,
            adopt: true,
            accepted: &mut accepted,
            failures: &mut failures,
        };
        for ms in [18000, 18001] {
            review.measure(
                "check",
                super::DurationMeasurement {
                    subject: "case".into(),
                    ms,
                    limit: 5000,
                    location: None,
                    exempt: false,
                },
            );
        }
        assert_eq!(failures.len(), 1);
        assert_eq!(accepted["check case"], 6000);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-SELECT-016"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-DETAIL-016"))]
    fn page_windows_clamp_end_offsets_and_advance() {
        assert_eq!(
            page_window(5, 2, 2),
            super::PageWindow {
                offset: 2,
                end: 4,
                next: Some(4),
            }
        );
        assert_eq!(
            page_window(5, 9, 2),
            super::PageWindow {
                offset: 5,
                end: 5,
                next: None,
            }
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-FLAGS-009"))]
    fn system_names_and_utf8_truncation_are_bounded() {
        assert!(valid_system_name("x86_64-linux"));
        assert!(!valid_system_name("../x86_64-linux"));
        let (value, truncated) = truncate_utf8("café", 4);
        assert!(truncated);
        assert!(value.len() <= 4);
        assert!(value.is_char_boundary(value.len()));
    }
}

pub struct HuntVariant {
    pub check: String,
    pub seed: u64,
    pub derivation: String,
    pub passed: bool,
}
