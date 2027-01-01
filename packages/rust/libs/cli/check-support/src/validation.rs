use crate::context::CheckError;
use crate::model::valid_system_name;
use bloomery_cli_types::{CheckArgs, CheckOperation};

pub fn validate_args(args: &CheckArgs) -> Result<(), CheckError> {
    if args.operation.is_some()
        && (!args.selectors.is_empty()
            || !args.systems.is_empty()
            || args.jobs.is_some()
            || args.failure_details.is_some()
            || args.failure_details_limit.is_some()
            || args.failure_details_lines.is_some()
            || args.failure_details_bytes.is_some()
            || args.no_cutoff
            || args.init_durations
            || args.eval_costs.is_some()
            || args.init_eval_costs
            || args.fail_fast)
    {
        return Err(CheckError::usage(
            "execution options --failure-details, --no-failure-details, --failure-details-limit, --failure-details-lines, --failure-details-bytes, --check, --system, --jobs, --no-cutoff, --init-durations, --init-eval-costs, --eval-costs, and --fail-fast are not accepted before retrieval subcommands",
        ));
    }
    if args.jobs == Some(0) {
        return Err(CheckError::usage("--jobs must be a positive integer"));
    }
    for selector in &args.selectors {
        if selector.is_empty() {
            return Err(CheckError::usage("--check selectors must not be empty"));
        }
    }
    for system in &args.systems {
        if !valid_system_name(system) {
            return Err(CheckError::usage(format!(
                "invalid Nix system name '{system}'"
            )));
        }
    }
    match &args.operation {
        Some(CheckOperation::List(list)) => {
            validate_page_values(list.offset, list.limit)?;
            if list.selectors.iter().any(String::is_empty) {
                return Err(CheckError::usage("--check selectors must not be empty"));
            }
            for system in &list.systems {
                if !valid_system_name(system) {
                    return Err(CheckError::usage(format!(
                        "invalid Nix system name '{system}'"
                    )));
                }
            }
        }
        Some(CheckOperation::Failures(failures) | CheckOperation::Evidence(failures)) => {
            validate_page_values(failures.offset, failures.limit)?;
        }
        Some(CheckOperation::Details(details)) => {
            validate_page_values(details.offset.unwrap_or(0), details.limit)?;
            if details.failure.is_empty() {
                return Err(CheckError::usage("failure ID must not be empty"));
            }
        }
        Some(CheckOperation::Hunt {
            check,
            repeat,
            seed,
        }) => {
            if check.is_empty()
                || *repeat == 0
                || seed.unwrap_or(0).saturating_add(u64::from(*repeat) - 1) > i64::MAX as u64
            {
                return Err(CheckError::usage(
                    "hunting requires --check, positive --repeat and seeds within 0..=9223372036854775807",
                ));
            }
        }
        Some(CheckOperation::Flakes { offset, limit }) => validate_page_values(*offset, *limit)?,
        Some(CheckOperation::Timings(args)) => validate_page_values(0, args.limit)?,
        Some(CheckOperation::Health(health)) => {
            validate_page_values(health.offset, health.limit)?;
        }
        Some(CheckOperation::HealthUpdate(_)) | None => {}
    }
    Ok(())
}

fn validate_page_values(_offset: usize, limit: usize) -> Result<(), CheckError> {
    if limit == 0 {
        return Err(CheckError::usage("--limit must be a positive integer"));
    }
    Ok(())
}
