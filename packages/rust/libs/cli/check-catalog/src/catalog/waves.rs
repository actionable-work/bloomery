use super::*;
use bloomery_check_support::batch::{Batch, retain_logs};

/// One wave: the same derivations and options for every attempt.
pub(super) struct Wave<'a> {
    pub(super) root: &'a Path,
    pub(super) derivations: &'a [String],
    pub(super) options: BatchOptions,
    pub(super) jobs: Option<u32>,
    pub(super) log_path: &'a Path,
    pub(super) cancellation: &'a CancellationToken,
    pub(super) progress: Option<&'a NixProgressCollector>,
}

impl NixCli {
    pub(super) fn run_waves(
        &self,
        root: &Path,
        derivations: &[String],
        options: BatchOptions,
        log_path: &Path,
        cancellation: CancellationToken,
        progress: Option<&NixProgressCollector>,
    ) -> BatchRealization {
        let waves = self.leases.run_waves(derivations.len(), options.unbuilt);
        let path_for = |start| {
            if start == 0 {
                log_path.to_owned()
            } else {
                log_path.with_extension(format!("wave-{start}.log"))
            }
        };
        let results = waves.execute(
            || cancellation.is_canceled(),
            |range, jobs| {
                let path = path_for(range.start);
                let wave = Wave {
                    root,
                    derivations: &derivations[range],
                    options,
                    jobs,
                    log_path: &path,
                    cancellation: &cancellation,
                    progress,
                };
                self.run_wave(&wave, &|| cancellation.is_canceled())
            },
            |(batch, _)| batch.should_stop(options.fail_fast),
        );
        let mut outcome = BatchRealization::default();
        for (start, (batch, retries)) in results {
            outcome.merge(batch);
            if let Err(error) = retain_logs(log_path, &path_for(start), retries) {
                outcome.operational_error = Some(format!("unable to retain wave log: {error}"));
            }
        }
        outcome.canceled |= cancellation.is_canceled();
        outcome
    }

    /// Run a wave and its retries, as [`Batch::run`] decides them.
    pub(super) fn run_wave(
        &self,
        wave: &Wave<'_>,
        canceled: &dyn Fn() -> bool,
    ) -> (BatchRealization, usize) {
        let mut args = batch_build_args(
            wave.derivations,
            wave.options.fail_fast,
            None,
            self.limits(wave.root, wave.jobs),
        );
        if wave.options.rebuild {
            args.push("--rebuild".into());
        }
        args.extend(["--log-format".into(), "internal-json".into()]);
        let batch = Batch {
            log_path: wave.log_path,
            roots: wave.derivations,
            rebuild: wave.options.rebuild,
        };
        batch.run(canceled, |path| {
            self.logged_status(&LoggedCommand {
                program: None,
                root: wave.root,
                args: &args,
                log_path: path,
                cancellation: wave.cancellation.clone(),
                failure_code: "NixBatchFailed",
                failure_description: "batched Nix realization failed",
                progress: wave.progress,
            })
        })
    }
}

#[cfg(test)]
mod tests;
