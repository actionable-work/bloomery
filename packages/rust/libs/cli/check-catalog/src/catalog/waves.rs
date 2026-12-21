use super::*;

impl NixCli {
    pub(super) fn run_waves(
        &self,
        root: &Path,
        derivations: &[String],
        options: BatchOptions,
        log_path: &Path,
        cancellation: CancellationToken,
        progress: Option<&NixProgressCollector>,
    ) -> NixTaskResult<()> {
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
                let mut args = batch_build_args(
                    &derivations[range],
                    options.fail_fast,
                    None,
                    self.limits(root, jobs),
                );
                if options.rebuild {
                    args.push("--rebuild".into());
                }
                args.extend(["--log-format".into(), "internal-json".into()]);
                let cancellation = cancellation.clone();

                self.run_logged_command(LoggedCommand {
                    program: None,
                    root,
                    args: &args,
                    log_path: &path,
                    cancellation,
                    failure_code: "NixBatchFailed",
                    failure_description: "batched Nix realization failed",
                    progress,
                })
            },
            |result| match result {
                NixTaskResult::Succeeded(_) => false,
                NixTaskResult::Failed { .. } => options.fail_fast,
                _ => true,
            },
        );
        let mut outcome = NixTaskResult::Succeeded(());
        for (start, result) in results {
            if start != 0
                && let Err(error) = append_log(log_path, &path_for(start))
            {
                return NixTaskResult::OperationalError(format!(
                    "unable to retain wave log: {error}"
                ));
            }
            match result {
                NixTaskResult::Succeeded(_) => {}
                NixTaskResult::Failed { .. } if !matches!(outcome, NixTaskResult::Succeeded(_)) => {
                }
                _ => outcome = result,
            }
        }
        if cancellation.is_canceled() {
            NixTaskResult::Canceled
        } else {
            outcome
        }
    }
}

fn append_log(target: &Path, path: &Path) -> io::Result<()> {
    let mut log = open_private_log(target, true)?;
    writeln!(log)?;
    io::copy(&mut File::open(path)?, &mut log)?;
    fs::remove_file(path)
}
