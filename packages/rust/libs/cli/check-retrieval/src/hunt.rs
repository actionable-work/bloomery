use bloomery_check_catalog::catalog::{HuntVariant, NixBackend};
use bloomery_check_output::context::HealthContext;
use bloomery_check_output::{hunt::Report, render::report_error};
use bloomery_check_selection::selection::{discover_for_selection, select_ids};
use bloomery_check_storage::store::RunStore;
use bloomery_check_support::context::CheckError;
use bloomery_check_support::interrupt::CancellationToken;
use std::io::Write;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use std::path::Path;

fn collect(
    backend: &dyn NixBackend,
    root: &Path,
    variants: &[HuntVariant],
) -> (Report, Vec<String>) {
    let mut report = Report::default();
    let mut errors = Vec::new();
    for variant in variants {
        match backend.read_derivation_log(root, &variant.derivation) {
            Ok(log) => report.record(variant, &log),
            Err(error) => {
                report.record(variant, &[]);
                errors.push(format!("{} seed {}: {error}", variant.check, variant.seed));
            }
        }
    }
    (report, errors)
}

fn hunt(
    ctx: &HealthContext<'_, dyn NixBackend + '_>,
    check: String,
    repeat: u32,
    first: u64,
    stdout: &mut impl Write,
) -> Result<ExitCode, CheckError> {
    let selectors = [check];
    let cancellation = CancellationToken::new(ctx.interrupt.clone());
    let catalog = discover_for_selection(ctx.root, &selectors, &[], ctx.backend, cancellation)?;
    let selected = select_ids(&catalog.ids, &selectors).map_err(CheckError::usage)?;
    let system = catalog
        .systems
        .first()
        .ok_or_else(|| CheckError::usage("select a Rust test check"))?;
    let prefix = format!("nix:{system}:");
    let attrs: Vec<_> = selected
        .iter()
        .filter_map(|id| id.strip_prefix(&prefix))
        .filter(|name| name.ends_with(":test"))
        .collect();
    let variants = ctx
        .backend
        .hunt(ctx.root, system, &attrs, first, repeat)
        .map_err(CheckError::operational)?;
    if variants.is_empty() {
        return Err(CheckError::usage(
            "no selected Rust test check supports hunting",
        ));
    }
    let (report, mut errors) = collect(ctx.backend, ctx.root, &variants);
    let rows = report.rows(first);
    let store = RunStore::open(ctx.root, ctx.cache_base).map_err(CheckError::operational)?;
    if let Err(error) = store.retain_hunt(&rows) {
        errors.push(format!("unable to retain hunt results: {error}"));
    }
    bloomery_check_output::render::hunt(
        report.failed,
        rows,
        errors,
        variants.len(),
        ctx.json_mode,
        stdout,
    )
}

pub fn run(
    ctx: &HealthContext<'_, dyn NixBackend + '_>,
    check: String,
    repeat: u32,
    seed: Option<u64>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let first = seed.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64
    });
    hunt(ctx, check, repeat, first, stdout)
        .unwrap_or_else(|e| report_error(ctx.json_mode, &e, None, stdout, stderr))
}
