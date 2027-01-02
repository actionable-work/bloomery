//! Batched Nix realization: its result, and the attempts that produce it.
use crate::model::Notice;
use crate::task_log::open_private_log;
use bloomery_nix::FailureBlock;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

mod transfer;

/// Further attempts for a batch that failed only for transfer errors.
const RETRIES: usize = 2;

/// Result of one batched realization invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchRealization {
    pub reused: BTreeSet<String>,
    pub successful_batches: BTreeMap<String, String>,
    pub notices: Vec<Notice>,
    /// Admission ended internally, without a user interrupt.
    pub stopped: bool,
    pub failures: BTreeMap<String, FailureBlock>,
    pub dependencies: BTreeMap<String, Vec<String>>,
    pub canceled: bool,
    pub operational_error: Option<String>,
}

impl BatchRealization {
    pub fn merge(&mut self, batch: Self) {
        self.reused.extend(batch.reused);
        self.successful_batches.extend(batch.successful_batches);
        self.notices.extend(batch.notices);
        self.failures.extend(batch.failures);
        self.dependencies.extend(batch.dependencies);
        self.canceled |= batch.canceled;
        self.stopped |= batch.stopped;
        self.operational_error = self.operational_error.take().or(batch.operational_error);
    }

    pub fn should_stop(&self, fail_fast: bool) -> bool {
        self.canceled
            || self.stopped
            || (fail_fast && (self.operational_error.is_some() || !self.failures.is_empty()))
    }
}

#[derive(Clone, Copy, Default)]
pub struct BatchOptions {
    pub unbuilt: Option<usize>,
    pub fail_fast: bool,
    pub rebuild: bool,
}

/// Segment retained realization output into one failure block per failed
/// derivation so details can be attributed without relying on the localized text.
pub fn segment_failure_blocks(text: &str) -> Vec<FailureBlock> {
    let extracted = bloomery_nix::log_messages(text);
    bloomery_nix::failure_blocks(&crate::details::normalize_display_text(&extracted))
}

/// One batch of roots whose output is retained at `log_path`.
pub struct Batch<'a> {
    pub log_path: &'a Path,
    pub roots: &'a [String],
    pub rebuild: bool,
}

/// How a recorded attempt ended.
enum Attempt {
    Settled,
    /// The build failed, and only for transfer errors.
    Unattributed(String),
}

impl Batch<'_> {
    /// Build the batch, again while it fails only for transfer errors.
    /// `build` writes its output to the given log and returns how Nix ended, or
    /// `None` after a cancellation. `canceled` is asked before each retry. Returns the result and the number of retries that
    /// ran.
    pub fn run(
        &self,
        canceled: &dyn Fn() -> bool,
        build: impl Fn(&Path) -> Result<Option<ExitStatus>, String>,
    ) -> (BatchRealization, usize) {
        let name = self.log_path.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        let mut batch = BatchRealization::default();
        let mut retries = 0;
        loop {
            // Each attempt reads its own log, never an earlier one.
            let path = attempt_path(self.log_path, retries);
            let message = match self.record(&mut batch, &path, &name, build(&path)) {
                Ok(Attempt::Settled) => break,
                Ok(Attempt::Unattributed(message)) => message,
                Err(error) => {
                    batch.operational_error = Some(error);
                    break;
                }
            };
            if canceled() {
                batch.canceled = true;
                batch.notices.push(failed_notice(message));
                break;
            }
            if retries == RETRIES {
                batch.notices.push(failed_notice(message.clone()));
                batch.operational_error = Some(message);
                break;
            }
            retries += 1;
            batch.notices.push(Notice {
                code: "NixBatchRetried".into(),
                message: format!(
                    "only transfers failed, running the batch again (retry {retries} of {RETRIES}): {message}"
                ),
            });
        }
        (batch, retries)
    }

    fn record(
        &self,
        batch: &mut BatchRealization,
        path: &Path,
        name: &str,
        result: Result<Option<ExitStatus>, String>,
    ) -> Result<Attempt, String> {
        let status = match result? {
            Some(status) if status.success() => {
                batch
                    .successful_batches
                    .extend(self.roots.iter().map(|drv| (drv.clone(), name.to_owned())));
                return Ok(Attempt::Settled);
            }
            Some(status) => status,
            None => {
                batch.canceled = true;
                return Ok(Attempt::Settled);
            }
        };
        let errors = File::open(path)
            .and_then(|file| bloomery_nix::build_errors(io::BufReader::new(file)))
            .map_err(|e| format!("reading {name}: {e}"))?;
        let errors = crate::details::normalize_display_text(&errors);
        let message = format!(
            "{name} (batched Nix realization failed with {}) {}",
            bloomery_nix::status_text(status),
            errors.chars().take(2048).collect::<String>()
        );
        let retained = fs::read(path).map_err(|e| format!("reading {name}: {e}"))?;
        for block in segment_failure_blocks(&String::from_utf8_lossy(&retained)) {
            batch.failures.insert(block.derivation.clone(), block);
        }
        // Not every build failure is in the errors: Nix names failed roots only
        // at the end, which an abort skips. So also require its own count of
        // failed builds, and that it ended by itself.
        let diagnostics = bloomery_nix::error_diagnostics(retained.as_slice())
            .map_err(|e| format!("reading {name}: {e}"))?;
        let unattributed = !self.rebuild
            && status.code().is_some()
            && batch.failures.is_empty()
            && transfer::only_transfer_errors(&diagnostics)
            && bloomery_nix::no_build_failed(retained.as_slice())
                .map_err(|e| format!("reading {name}: {e}"))?;
        if unattributed {
            return Ok(Attempt::Unattributed(message));
        }
        batch.notices.push(failed_notice(message.clone()));
        if self.rebuild || batch.failures.is_empty() {
            return Err(message);
        }
        Ok(Attempt::Settled)
    }
}

fn failed_notice(message: String) -> Notice {
    Notice {
        code: "NixBatchFailed".into(),
        message,
    }
}

/// The retained log of one attempt; the first keeps the batch's own path.
fn attempt_path(path: &Path, attempt: usize) -> PathBuf {
    if attempt == 0 {
        path.to_owned()
    } else {
        path.with_extension(format!("retry-{attempt}.log"))
    }
}

/// Move the logs of a finished batch and its `retries` into `target`, which
/// may be the batch's own log.
pub fn retain_logs(target: &Path, log_path: &Path, retries: usize) -> io::Result<()> {
    for attempt in usize::from(target == log_path)..=retries {
        let path = attempt_path(log_path, attempt);
        let mut log = open_private_log(target, true)?;
        if attempt == 0 {
            writeln!(log)?;
        } else {
            writeln!(log, "\n--- attempt {} of {} ---", attempt + 1, RETRIES + 1)?;
        }
        io::copy(&mut File::open(&path)?, &mut log)?;
        fs::remove_file(path)?;
    }
    Ok(())
}
