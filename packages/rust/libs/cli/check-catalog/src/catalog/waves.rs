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
                let mut args = batch_build_args(
                    &derivations[range.clone()],
                    options.fail_fast,
                    None,
                    self.limits(root, jobs),
                );
                if options.rebuild {
                    args.push("--rebuild".into());
                }
                args.extend(["--log-format".into(), "internal-json".into()]);
                let cancellation = cancellation.clone();

                let result = self.run_logged_command(LoggedCommand {
                    program: None,
                    root,
                    args: &args,
                    log_path: &path,
                    cancellation,
                    failure_code: "NixBatchFailed",
                    failure_description: "batched Nix realization failed",
                    progress,
                });
                let mut batch = BatchRealization::default();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if let Err(error) = record_wave(
                    &mut batch,
                    &path,
                    &name,
                    &derivations[range],
                    result,
                    options.rebuild,
                ) {
                    batch.operational_error = Some(error);
                }
                batch
            },
            |batch| batch.should_stop(options.fail_fast),
        );
        let mut outcome = BatchRealization::default();
        for (start, batch) in results {
            outcome.merge(batch);
            if start != 0
                && let Err(error) = append_log(log_path, &path_for(start))
            {
                outcome.operational_error = Some(format!("unable to retain wave log: {error}"));
            }
        }
        outcome.canceled |= cancellation.is_canceled();
        outcome
    }
}

fn append_log(target: &Path, path: &Path) -> io::Result<()> {
    let mut log = open_private_log(target, true)?;
    writeln!(log)?;
    io::copy(&mut File::open(path)?, &mut log)?;
    fs::remove_file(path)
}

fn record_wave(
    batch: &mut BatchRealization,
    path: &Path,
    name: &str,
    roots: &[String],
    result: NixTaskResult<()>,
    rebuild: bool,
) -> Result<(), String> {
    let status = match result {
        NixTaskResult::Succeeded(_) => {
            batch
                .successful_batches
                .extend(roots.iter().map(|drv| (drv.clone(), name.to_owned())));
            return Ok(());
        }
        NixTaskResult::Failed { message, .. } => message,
        NixTaskResult::OperationalError(error) => return Err(error),
        NixTaskResult::Canceled => {
            batch.canceled = true;
            return Ok(());
        }
    };
    let errors = File::open(path)
        .and_then(|file| bloomery_nix::build_errors(io::BufReader::new(file)))
        .map_err(|e| format!("reading {name}: {e}"))?;
    let errors = bloomery_check_support::details::normalize_display_text(&errors);
    let message = format!(
        "{name} ({status}) {}",
        errors.chars().take(2048).collect::<String>()
    );
    batch.notices.push(Notice {
        code: "NixBatchFailed".into(),
        message: message.clone(),
    });
    let retained = fs::read(path).map_err(|e| format!("reading {name}: {e}"))?;
    for block in segment_failure_blocks(&String::from_utf8_lossy(&retained)) {
        batch.failures.insert(block.derivation.clone(), block);
    }
    if rebuild || batch.failures.is_empty() {
        return Err(message);
    }
    Ok(())
}
