pub use bloomery_check_model::*;
pub use bloomery_nix::{EvalCost, valid_system_name, visit_evaluation_inputs};
pub use bloomery_summary_model::EVALUATION_SUMMARY;
pub const FAILURE_PAGE_LIMIT: usize = bloomery_cli_types::DEFAULT_PAGE_LIMIT;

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

#[cfg(test)]
mod tests {
    use super::{truncate_utf8, valid_system_name};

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
