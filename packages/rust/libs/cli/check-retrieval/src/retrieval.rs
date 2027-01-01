use bloomery_check_catalog::catalog::{BuilderOutput, NixBackend, builder_output, log_messages};
use bloomery_check_output::context::HealthContext;
use bloomery_check_output::{
    output::{self, DetailPage},
    render::{report_error, write_page},
};
use bloomery_check_selection::selection::{discover_for_selection, select_ids};
use bloomery_check_storage::store;
use bloomery_check_support::details::{
    diagnostic_detail_text, display_records, normalize_display_bytes,
};
use bloomery_check_support::{
    context::CheckError,
    interrupt::CancellationToken,
    model::{FailureRecord, RunRecord},
};
use bloomery_cli_types::{DetailsArgs, FailureArgs, ListArgs};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

pub fn run_list(
    args: ListArgs,
    context: &HealthContext<'_, dyn NixBackend + '_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let cancellation = CancellationToken::new(context.interrupt.clone());
    let catalog = match discover_for_selection(
        context.root,
        &args.selectors,
        &args.systems,
        context.backend,
        cancellation,
    ) {
        Ok(catalog) => catalog,
        Err(error) => {
            return report_error(context.json_mode, &error, None, stdout, stderr);
        }
    };
    let ids = match select_ids(&catalog.ids, &args.selectors) {
        Ok(ids) => ids,
        Err(message) => {
            return report_error(
                context.json_mode,
                &CheckError::usage(message),
                None,
                stdout,
                stderr,
            );
        }
    };
    let page = match output::list_page(
        &ids,
        &catalog.systems,
        &catalog.notices,
        args.offset,
        args.limit,
    ) {
        Ok(page) => page,
        Err(message) => {
            return report_error(
                context.json_mode,
                &CheckError::operational(message),
                None,
                stdout,
                stderr,
            );
        }
    };
    let bytes = if context.json_mode {
        page.bytes.clone()
    } else {
        output::list_text(&ids, &catalog.systems, args.offset, &page).into_bytes()
    };
    write_page(context.json_mode, context.color, bytes, stdout, stderr)
}

pub fn run_evidence(
    args: FailureArgs,
    context: &HealthContext<'_, dyn NixBackend + '_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let (record, _) = match store::load_run(context.root, context.cache_base, args.run.as_deref()) {
        Ok(record) => record,
        Err(error) => return report_error(context.json_mode, &error, None, stdout, stderr),
    };
    let bytes = output::evidence_page(&record, args.offset, args.limit, context.json_mode);
    write_page(context.json_mode, context.color, bytes, stdout, stderr)
}

pub fn run_failures(
    root: &Path,
    args: FailureArgs,
    json_mode: bool,
    color: bloomery_cli_output::ColorMode,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    cache_base: Option<&Path>,
) -> ExitCode {
    let (record, _) = match store::load_run(root, cache_base, args.run.as_deref()) {
        Ok(record) => record,
        Err(error) => return report_error(json_mode, &error, None, stdout, stderr),
    };
    let page = output::failure_page(&record, args.offset, args.limit);
    let bytes = if json_mode {
        page.bytes
    } else {
        output::failures_text(&record, args.offset, &page).into_bytes()
    };
    write_page(json_mode, color, bytes, stdout, stderr)
}

pub fn run_timings(
    args: bloomery_cli_types::TimingsArgs,
    context: &HealthContext<'_, dyn NixBackend + '_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let (record, directory) =
        match store::load_run(context.root, context.cache_base, args.run.as_deref()) {
            Ok(record) => record,
            Err(error) => return report_error(context.json_mode, &error, None, stdout, stderr),
        };
    use bloomery_cli_types::TimingView;
    let bytes = match args.view {
        TimingView::Checks => {
            let evaluation = match store::read_evaluation(&directory) {
                Ok(costs) => costs,
                Err(error) => return report_error(context.json_mode, &error, None, stdout, stderr),
            };
            output::timings(&record, args.limit, context.json_mode, evaluation)
        }
        TimingView::Tests | TimingView::Binaries => {
            let rows = match store::read_test_timings(&directory) {
                Ok(rows) => rows,
                Err(error) => return report_error(context.json_mode, &error, None, stdout, stderr),
            };
            output::test_timings(
                &record,
                rows,
                args.view == TimingView::Tests,
                args.limit,
                context.json_mode,
            )
        }
    };
    write_page(context.json_mode, context.color, bytes, stdout, stderr)
}

pub fn run_details(
    args: DetailsArgs,
    context: &HealthContext<'_, dyn NixBackend + '_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let root = context.root;
    let (record, directory) = match store::load_run(root, context.cache_base, args.run.as_deref()) {
        Ok(record) => record,
        Err(error) => return report_error(context.json_mode, &error, None, stdout, stderr),
    };
    let Some(failure) = record
        .failures
        .iter()
        .find(|failure| failure.id == args.failure)
    else {
        return report_error(
            context.json_mode,
            &CheckError::retrieval(format!(
                "failure '{}' is not available in run '{}'",
                args.failure, record.id
            )),
            Some(&record.id),
            stdout,
            stderr,
        );
    };
    let records = match detail_records(failure, &directory, root, context.backend) {
        Ok(records) => records,
        Err(message) => {
            return report_error(
                context.json_mode,
                &CheckError::retrieval(message),
                Some(&record.id),
                stdout,
                stderr,
            );
        }
    };
    let detail = detail_page(&record, failure, &records, args.offset, args.limit);
    let page = output::details_page(detail);
    let bytes = if context.json_mode {
        page.bytes
    } else {
        output::details_text(&detail, &page).into_bytes()
    };
    write_page(context.json_mode, context.color, bytes, stdout, stderr)
}

fn detail_page<'a>(
    run: &'a RunRecord,
    failure: &'a FailureRecord,
    records: &'a [String],
    offset: Option<usize>,
    limit: usize,
) -> DetailPage<'a> {
    let outcome = run
        .outcomes
        .iter()
        .find(|outcome| outcome.id == failure.check);
    let requested_offset = offset.unwrap_or_else(|| {
        if failure.focus_tail {
            output::failure_focused_offset(run, failure, outcome, records, limit)
        } else {
            0
        }
    });
    DetailPage {
        run,
        failure,
        outcome,
        records,
        requested_offset,
        limit,
    }
}

#[derive(Clone, Copy)]
pub struct DetailLimits {
    pub failures: usize,
    pub lines: usize,
    pub bytes: usize,
}

impl DetailLimits {
    pub fn write(
        self,
        run: &RunRecord,
        directory: &Path,
        context: &HealthContext<'_, dyn NixBackend + '_>,
        stdout: &mut impl Write,
    ) -> std::io::Result<()> {
        let color = bloomery_cli_output::color_enabled(
            bloomery_cli_output::Stream::Stdout,
            false,
            context.color,
        );
        for failure in run.failures.iter().take(self.failures) {
            if context.interrupt.is_set() {
                return Ok(());
            }
            writeln!(
                stdout,
                "\n--- {} · {} ---",
                failure.id,
                output::safe_field(&failure.check, 512)
            )?;
            let records = match detail_records(failure, directory, context.root, context.backend) {
                Ok(records) => records,
                Err(reason) => {
                    writeln!(
                        stdout,
                        "Details unavailable: {}. Run `bloomery check details {} --run {}`.",
                        output::safe_field(&reason, 512),
                        failure.id,
                        run.id
                    )?;
                    continue;
                }
            };
            let detail = detail_page(run, failure, &records, Some(0), self.lines);
            let (text, truncated) = output::expanded_details(&detail, self.bytes, color);
            stdout.write_all(text.as_bytes())?;
            if truncated {
                writeln!(
                    stdout,
                    "Failure details truncated; run `bloomery check details {} --run {} --offset 0`",
                    failure.id, run.id
                )?;
            }
        }
        if run.failures.len() > self.failures {
            writeln!(
                stdout,
                "More failures: `bloomery check failures --run {} --offset {}`",
                run.id, self.failures
            )?;
        }
        Ok(())
    }
}

fn detail_records(
    failure: &FailureRecord,
    directory: &Path,
    root: &Path,
    backend: &dyn NixBackend,
) -> Result<Vec<String>, String> {
    let mut records = if let Some(log) = &failure.log {
        let path = store::resolve_log_path(directory, log)?;
        let bytes = fs::read(&path).map_err(|error| {
            format!(
                "retained detail log is unavailable: {} ({error})",
                path.display()
            )
        })?;
        match failure
            .nix_log
            .as_deref()
            .map(|drv| builder_output(&bytes, drv))
        {
            Some(BuilderOutput::Captured(text)) if text.is_empty() => {
                return Ok(vec![
                    "the builder produced no output before failing".to_owned(),
                ]);
            }
            Some(BuilderOutput::Captured(text)) => {
                return Ok(normalize_display_bytes(text.as_bytes()));
            }
            Some(BuilderOutput::PlainText) => normalize_display_bytes(&bytes),
            Some(BuilderOutput::MissingActivity) | None => {
                let messages = log_messages(&String::from_utf8_lossy(&bytes));
                normalize_display_bytes(messages.as_bytes())
            }
        }
    } else {
        display_records(&diagnostic_detail_text(
            &failure.code,
            &failure.message,
            failure.location.as_ref(),
            &failure.notes,
        ))
    };
    if let Some(nix_log) = &failure.nix_log {
        let derivation_records = store::retain_derivation_records(directory, nix_log, || {
            match backend.read_derivation_log(root, nix_log) {
                Ok(log) => normalize_display_bytes(&log),
                Err(error) => display_records(
                    &bloomery_check_support::details::normalize_display_text(&format!(
                        "Nix derivation log unavailable: {error}. Logs may be disabled, on a remote builder or in another store. The derivation may not have been built in this run (substituted, or a dependency failed)."
                    )),
                ),
            }
        })?;
        records.extend(derivation_records);
    }
    if records.is_empty() {
        Ok(vec!["(no retained output)".to_owned()])
    } else {
        Ok(records)
    }
}

pub fn run_flakes(
    offset: usize,
    limit: usize,
    context: &HealthContext<'_, dyn NixBackend + '_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let history = store::RunStore::open(context.root, context.cache_base).and_then(|store| {
        store
            .flakes()
            .map_err(|error| format!("Unable to read local flake history: {error}"))
    });
    match history {
        Ok(rows) => write_page(
            context.json_mode,
            context.color,
            output::flakes(&rows, offset, limit, context.json_mode),
            stdout,
            stderr,
        ),
        Err(message) => report_error(
            context.json_mode,
            &CheckError::retrieval(message),
            None,
            stdout,
            stderr,
        ),
    }
}
