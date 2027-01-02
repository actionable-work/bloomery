use bloomery_check_catalog::catalog::{self, BatchRealization, CheckPlan};
use bloomery_check_support::model::{CheckRecord, FailureDraft, Outcome};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
pub struct NixOutcomeInputs<'a> {
    pub plans: &'a BTreeMap<String, CheckPlan>,
    pub dependencies: &'a BTreeMap<String, Vec<String>>,
    pub batch: &'a BatchRealization,
    pub batch_log: &'a Option<String>,
    pub batch_canceled: bool,
    pub valid: &'a BTreeSet<String>,
}

pub fn apply_nix_outcomes(
    nix_checks: &[String],
    inputs: &NixOutcomeInputs<'_>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
) {
    for id in nix_checks {
        let Some(plan) = inputs.plans.get(id) else {
            continue;
        };
        apply_nix_plan(id, plan, inputs, outcomes, failures);
    }
}

fn apply_nix_plan(
    id: &str,
    plan: &CheckPlan,
    inputs: &NixOutcomeInputs<'_>,
    outcomes: &mut BTreeMap<String, CheckRecord>,
    failures: &mut Vec<FailureDraft>,
) {
    let outcome = outcomes.get_mut(id).expect("selected Nix check");
    if let Some(log) = inputs.batch_log {
        outcome.logs.push(log.clone());
    }
    if let Some(error) = plan.output_error(inputs.valid) {
        outcome.outcome = Outcome::Failed;
        failures.push(nix_plan_failure(id, &error, failures.len()));
        return;
    }
    let Some(derivation) = plan.derivation.as_ref() else {
        outcome.outcome = Outcome::NotRun;
        return;
    };
    let all_valid = !plan.outputs.is_empty()
        && plan
            .outputs
            .iter()
            .all(|output| inputs.valid.contains(output));
    let own_block = inputs.batch.failures.get(derivation);
    let dependency_cause = own_block
        .is_none_or(|block| block.log_hint.is_none())
        .then(|| causal_failure(derivation, &inputs.batch.failures, inputs.dependencies))
        .flatten();
    if let Some(cause) = dependency_cause {
        outcome.outcome = Outcome::Failed;
        failures.push(failure_from_block(
            id,
            &cause,
            inputs.batch_log.clone(),
            derivation,
            failures.len(),
        ));
        return;
    }
    if let Some(block) = own_block {
        outcome.outcome = Outcome::Failed;
        failures.push(failure_from_block(
            id,
            block,
            inputs.batch_log.clone(),
            derivation,
            failures.len(),
        ));
        return;
    }
    outcome.outcome = if all_valid {
        Outcome::Passed
    } else if inputs.batch_canceled {
        Outcome::Canceled
    } else if inputs.batch.stopped {
        Outcome::NotRun
    } else if inputs.batch.failures.is_empty() && inputs.batch.operational_error.is_none() {
        let error = catalog::PlanError {
            code: "MissingCheckOutput".into(),
            message: match inputs.batch.successful_batches.get(derivation) {
                Some(name) => format!(
                    "Outputs of {derivation} are missing after {name} returned exit code 0. See logs/nix-batch.log."
                ),
                None => format!(
                    "Outputs of {derivation} are missing. No successful Nix invocation was recorded for this derivation."
                ),
            },
        };
        failures.push(nix_plan_failure(id, &error, failures.len()));
        Outcome::Failed
    } else {
        Outcome::NotRun
    };
}

fn nix_plan_failure(id: &str, error: &catalog::PlanError, occurrence: usize) -> FailureDraft {
    FailureDraft {
        check: id.to_owned(),
        code: error.code.clone(),
        subject: None,
        location: None,
        message: error.message.clone(),
        notes: Vec::new(),
        log: None,
        nix_log: None,
        focus_tail: false,
        occurrence,
    }
}

fn failure_from_block(
    check: &str,
    block: &catalog::FailureBlock,
    log: Option<String>,
    check_derivation: &str,
    occurrence: usize,
) -> FailureDraft {
    let drv = block.log_hint.as_ref().unwrap_or(&block.derivation);
    FailureDraft {
        check: check.to_owned(),
        code: block.code.clone(),
        subject: (drv != check_derivation).then(|| drv.clone()),
        location: None,
        message: if block.message.is_empty() {
            "Nix check failed".to_owned()
        } else {
            block.message.clone()
        },
        notes: block.excerpt.clone(),
        log,
        nix_log: Some(drv.clone()),
        focus_tail: true,
        occurrence,
    }
}

/// Walk a derivation's input closure for the first failed dependency so a
/// dependency-only failure retains a useful derivation log. The starting
/// derivation is excluded so a check's own failure is not mistaken for a cause.
fn causal_failure(
    derivation: &str,
    failures: &BTreeMap<String, catalog::FailureBlock>,
    dependencies: &BTreeMap<String, Vec<String>>,
) -> Option<catalog::FailureBlock> {
    let mut queue = VecDeque::new();
    if let Some(inputs) = dependencies.get(derivation) {
        queue.extend(inputs.iter().cloned());
    }
    let mut seen = BTreeSet::new();
    while let Some(current) = queue.pop_front() {
        if !seen.insert(current.clone()) {
            continue;
        }
        if let Some(block) = failures.get(&current) {
            return Some(block.clone());
        }
        if let Some(inputs) = dependencies.get(&current) {
            for input in inputs {
                queue.push_back(input.clone());
            }
        }
    }
    None
}
