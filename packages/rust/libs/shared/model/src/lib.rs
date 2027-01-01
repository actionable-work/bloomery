//! Workspace context and compatible exports for model consumers.
use std::path::PathBuf;

pub use bloomery_config_model::{Config, catalog, config, specifications};
pub use bloomery_policy_model::{
    blast_radius, build_script_inputs, clippy, health, layers, unused_dependencies,
};
pub mod slow_tests {
    pub use bloomery_policy_model::slow_tests::*;
    pub use bloomery_test_model::{DurationSources, TimedTest};
}
pub use bloomery_schema::{RequirementId, diagnostics, is_requirement_id, parse_requirement_id};
pub use bloomery_spec_model::*;
pub use bloomery_test_model::{Evidence, TestSite};
pub use diagnostics::{Diagnostic, SourceLocation, render_diagnostics, sort_diagnostics};

#[derive(Debug, Clone)]
pub struct Context {
    pub root: PathBuf,
    pub config: Config,
    /// Specification enablement resolved against the analyzed tree.
    pub specs_enabled: bool,
    pub areas: Vec<Area>,
}

/// Guidance shown when a command needs specification management but it is off.
pub const SPEC_MANAGEMENT_DISABLED_MESSAGE: &str =
    "specification management is disabled; set specs.enable = true or add .bloomery/specs";

impl Context {
    /// Whether specification management is active for this workspace.
    pub fn spec_management_enabled(&self) -> bool {
        self.specs_enabled
    }

    pub fn requirements(&self) -> impl Iterator<Item = (&Area, &Feature, &Requirement)> {
        self.areas.iter().flat_map(|area| {
            area.features.iter().flat_map(move |feature| {
                feature.groups.iter().flat_map(move |group| {
                    group
                        .requirements
                        .iter()
                        .map(move |requirement| (area, feature, requirement))
                })
            })
        })
    }
}
