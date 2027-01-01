use bloomery_check_control::interrupt::InterruptFlag;
use bloomery_cli_output as output;
use std::path::Path;

/// The subset of check-run context needed by retained health commands.
pub struct HealthContext<'a, Backend: ?Sized> {
    pub root: &'a Path,
    pub json_mode: bool,
    pub color: output::ColorMode,
    pub backend: &'a Backend,
    pub cache_base: Option<&'a Path>,
    /// The run's interrupt signal, so retained commands cancel like a check.
    pub interrupt: InterruptFlag,
}
