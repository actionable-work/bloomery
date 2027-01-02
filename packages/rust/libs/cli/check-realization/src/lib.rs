//! Admit selected derivations while the formatter-approved plan is evaluated.
pub mod edits;
pub mod outcomes;
mod priority;

use bloomery_check_catalog::catalog::{BatchOptions, BatchRealization, CheckPlan, NixBackend};
use bloomery_check_presentation::progress::ProgressReporter;
use bloomery_check_selection::cutoff::Cutoff;
use bloomery_check_selection::selection::{
    Catalog, PlannedCatalog, formatted_plan, realize_observing_checks,
};
use bloomery_check_storage::store;
use bloomery_check_support::{
    interrupt::CancellationToken,
    progress::{DerivationEvent, ProgressEvent, ProgressSink},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

pub struct Realization<'a> {
    pub backend: &'a dyn NixBackend,
    pub store: &'a store::RunStore,
    pub allocation: &'a store::RunAllocation,
    pub selected: &'a BTreeSet<String>,
    pub catalog: &'a Catalog,
    pub preflight: Option<&'a PlannedCatalog>,
    pub duration_path: &'a str,
    pub jobs: usize,
    pub push_roots: &'a std::sync::OnceLock<Vec<String>>,
    pub cutoff: Option<&'a std::sync::OnceLock<Cutoff>>,
    pub background: bool,
    pub options: BatchOptions,
}

type ProfilePlan = (CancellationToken, BTreeSet<String>);

enum Event {
    Flush,
    Probed(Probe),
    Path(String, CheckPlan),
    Ordinary(Vec<(String, CheckPlan)>),
    Planned(Result<PlannedCatalog, String>),
    Finished(usize, BatchRealization),
}

struct Probe {
    registered: BTreeSet<String>,
    hits: AdmissionHits,
}

type AdmissionHits = Result<BTreeSet<String>, String>;

fn admit(
    queue: &mut priority::Queue,
    batch: &mut BatchRealization,
    hits: AdmissionHits,
    cancel: &CancellationToken,
    sink: &ProgressSink,
) {
    match hits {
        Ok(hits) => {
            batch.reused.extend(hits.iter().cloned());
            queue.reuse(hits, sink);
        }
        Err(_) if cancel.is_canceled() || batch.notices.iter().any(|n| n.code == "NixAdmissionUnavailable") => {}
        Err(error) => batch.notices.push(bloomery_check_support::model::Notice {
            code: "NixAdmissionUnavailable".into(),
            message: format!("Cannot confirm cached outputs during admission ({error}). Continuing with Nix realization."),
        }),
    }
}

struct Registration {
    cancel: CancellationToken,
    active: bool,
    attempts: usize,
    last: Instant,
    backoff: Duration,
}

impl Registration {
    fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            active: false,
            attempts: 0,
            last: Instant::now(),
            backoff: Duration::ZERO,
        }
    }

    fn complete(&mut self, empty: bool) {
        self.active = false;
        self.backoff = if empty {
            (self.backoff * 2).clamp(Duration::from_millis(250), Duration::from_secs(1))
        } else {
            Duration::ZERO
        };
    }

    fn schedule(
        &mut self,
        queue: &priority::Queue,
        slots: usize,
        launch: impl FnOnce(Vec<String>, CancellationToken),
    ) -> Duration {
        if self.active || queue.is_empty() || self.cancel.is_canceled() {
            return Duration::ZERO;
        }
        let elapsed = self.last.elapsed();
        let delay =
            coalesce(true, self.attempts, slots, elapsed).max(self.backoff.saturating_sub(elapsed));
        if delay.is_zero() {
            let paths = queue.unregistered();
            if !paths.is_empty() {
                self.attempts += 1;
                self.last = Instant::now();
                self.active = true;
                launch(paths, self.cancel.clone());
            }
        }
        delay
    }
}

// Probe the first paths immediately, then group arrivals even when no
// derivation in a previous probe was registered yet.
fn coalesce(planning: bool, probes: usize, slots: usize, elapsed: Duration) -> Duration {
    if planning && probes >= slots {
        Duration::from_millis(250).saturating_sub(elapsed)
    } else {
        Duration::ZERO
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-044"))]
fn cached_bursts_have_a_fixed_deadline_and_flush_on_plan_completion() {
    let ms = Duration::from_millis;
    assert_eq!(coalesce(true, 1, 2, ms(0)), ms(0));
    assert_eq!(coalesce(true, 2, 2, ms(10)), ms(240));
    assert_eq!(coalesce(true, 2, 2, ms(250)), ms(0));
    assert_eq!(coalesce(false, 2, 2, ms(10)), ms(0));
}

fn worker<T>(name: &str, task: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
        .map_err(|_| format!("Nix {name} worker panicked"))
}

fn append_log(destination: &Path, part: &Path) -> std::io::Result<()> {
    let mut file = bloomery_check_support::private_file::private_open_options()
        .create(true)
        .append(true)
        .open(destination)?;
    std::io::Write::write_all(&mut file, b"\n")?;
    std::io::copy(&mut fs::File::open(part)?, &mut file)?;
    fs::remove_file(part)
}

fn plan_selection(
    run: &Realization<'_>,
    paths: mpsc::Sender<Event>,
    cancel: CancellationToken,
) -> Result<PlannedCatalog, String> {
    if run.preflight.is_some() {
        return Ok(PlannedCatalog::default());
    }
    let listener = Arc::new(move |id, plan| {
        let _ = paths.send(Event::Path(id, plan));
    });
    let client = run.backend.streaming(listener, cancel);
    formatted_plan(
        run.store.root(),
        run.catalog,
        run.selected,
        client.as_deref().unwrap_or(run.backend),
    )
}

// Resolve cutoff inputs on the planner thread so already eligible work
// can keep flowing and a failed lookup worker follows the same error path.
fn prepare_plan(
    run: &Realization<'_>,
    paths: mpsc::Sender<Event>,
    cancel: CancellationToken,
    builds: &CancellationToken,
) -> Result<PlannedCatalog, String> {
    let refreshed = plan_selection(run, paths.clone(), cancel)?;
    let planned = run.preflight.unwrap_or(&refreshed);
    if run.options.fail_fast && planned.plans.values().any(|p| p.eval_error.is_some()) {
        builds.cancel();
    }
    if let Some(cell) = run.cutoff {
        if planned.plans.values().any(|plan| plan.cutoff.is_some()) {
            // Preflight and non-streaming backends can have an entire lane
            // ready even though no path hints arrived during evaluation.
            let ordinary = planned
                .plans
                .iter()
                .filter(|(_, plan)| plan.cutoff.is_none())
                .map(|(id, plan)| (id.clone(), plan.clone()))
                .collect::<Vec<_>>();
            if !ordinary.is_empty() {
                let _ = paths.send(Event::Ordinary(ordinary));
            }
        }
        cell.get_or_init(|| {
            Cutoff::lookup(
                run.backend,
                run.store,
                planned,
                run.selected,
                &run.allocation.directory.join("cutoff-roots"),
                builds,
            )
        });
    }
    Ok(refreshed)
}

fn complete_plan(
    planned: &PlannedCatalog,
    queue: &mut priority::Queue,
    checks: &BTreeMap<String, Vec<String>>,
    ready: mpsc::Sender<ProfilePlan>,
    profiling: &CancellationToken,
    fail_fast: bool,
) {
    let mut valid = BTreeSet::new();
    for (id, plan) in &planned.plans {
        if let Some(drv) = &plan.derivation {
            valid.insert(id.clone());
            if checks.get(drv).is_some_and(|ids| ids.contains(id)) {
                queue.push(id, plan.clone());
            }
        }
    }
    if !valid.is_empty() && (valid.len() == planned.plans.len() || !fail_fast) {
        let _ = ready.send((profiling.clone(), valid));
    }
}

impl Realization<'_> {
    fn cached(
        &self,
        outputs: BTreeMap<String, Vec<String>>,
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<String>, String> {
        if self.options.rebuild || outputs.is_empty() {
            return Ok(BTreeSet::new());
        }
        let paths = outputs.values().flatten().cloned().collect::<Vec<_>>();
        let valid = self
            .backend
            .poll_outputs(self.store.root(), &paths, cancel)?;
        Ok(outputs
            .into_iter()
            .filter(|(_, paths)| !paths.is_empty() && paths.iter().all(|path| valid.contains(path)))
            .map(|(drv, _)| drv)
            .collect())
    }

    fn admit_pending(
        &self,
        queue: &mut priority::Queue,
        result: &mut BatchRealization,
        builds: &CancellationToken,
        sink: &ProgressSink,
    ) {
        if !builds.is_canceled() {
            let outputs = queue.remaining_outputs();
            queue.register(outputs.keys().cloned().collect());
            let unconfirmed = outputs.keys().cloned().collect::<Vec<_>>();
            let hits = self.cached(outputs, builds);
            // A completed lookup confirms every miss as waiting for a build.
            if let Ok(hits) = &hits {
                for drv in unconfirmed.into_iter().filter(|drv| !hits.contains(drv)) {
                    sink.work(DerivationEvent::NeedsBuild { drv });
                }
            }
            admit(queue, result, hits, builds, sink);
        }
    }

    fn hint(&self, queue: &mut priority::Queue, id: &str, plan: CheckPlan, sink: &ProgressSink) {
        if self.cutoff.is_some() && plan.cutoff.is_some() {
            return;
        }
        if let Some(drv) = &plan.derivation {
            sink.work(DerivationEvent::Discovered { drv: drv.clone() });
        }
        queue.push(id, plan);
    }

    fn probe(&self, paths: &[String], cancel: &CancellationToken) -> Result<Probe, String> {
        let root = self.store.root();
        let registered = self.backend.poll_outputs(root, paths, cancel)?;
        let hits = if registered.is_empty() || self.options.rebuild {
            Ok(BTreeSet::new())
        } else {
            let roots = registered.iter().cloned().collect::<Vec<_>>();
            self.backend
                .streamed_outputs(root, &roots, cancel)
                .and_then(|outputs| self.cached(outputs, cancel))
        };
        Ok(Probe { registered, hits })
    }

    fn batch_options(&self, plans: &[CheckPlan], planned: &PlannedCatalog) -> BatchOptions {
        let roots = plans.iter().filter_map(|plan| plan.derivation.as_ref());
        let unbuilt = bloomery_check_catalog::catalog::unbuilt_closure(
            roots,
            &planned.dependencies,
            &planned.outputs_by_derivation,
        );
        BatchOptions {
            unbuilt,
            ..self.options
        }
    }

    fn pending_checks(
        &self,
        planned: &PlannedCatalog,
        sink: &ProgressSink,
    ) -> BTreeMap<String, Vec<String>> {
        let empty = Cutoff::default();
        let cutoff = self.cutoff.and_then(|cell| cell.get()).unwrap_or(&empty);
        cutoff.emit_hits(sink);
        let (_, checks) = cutoff.batch(planned);
        self.push_roots
            .get_or_init(|| checks.keys().cloned().collect());
        checks
    }

    pub fn execute(
        &self,
        sink: &ProgressSink,
        refreshed: &mut PlannedCatalog,
        ready: mpsc::Sender<ProfilePlan>,
        cancellation: CancellationToken,
        review: impl Fn(&PlannedCatalog) -> bool,
    ) -> BatchRealization {
        let run = self;
        let fail_fast = run.options.fail_fast;
        let profiling = cancellation.child();
        let builds = cancellation.child();
        let mut result = BatchRealization::default();
        let (send, events) = mpsc::channel();
        thread::scope(|scope| {
            let tx = send.clone();
            let cancel = cancellation.clone();
            let admission = builds.clone();
            scope.spawn(move || {
                let plan = worker("planning", || {
                    prepare_plan(run, tx.clone(), cancel, &admission)
                })
                .and_then(|plan| plan);
                let _ = tx.send(Event::Planned(plan));
            });
            let mut queue = priority::Queue::load(run);
            let mut ready = Some(ready);
            let parallel = run.jobs > 1;
            let mut busy = vec![false; if parallel { 2 } else { 1 }];
            let mut logs = Vec::new();
            let mut progress = sink.clone();
            let mut planning = true;
            let mut probe = Registration::new(builds.child());
            let mut delay = Duration::ZERO;
            loop {
                let event = if delay.is_zero() {
                    events.recv().expect("scheduler owns a sender")
                } else {
                    events.recv_timeout(delay).unwrap_or(Event::Flush)
                };
                match event {
                    Event::Flush => {}
                    Event::Probed(Probe { registered, hits }) => {
                        if probe.cancel.is_canceled() {
                            continue;
                        }
                        probe.complete(registered.is_empty());
                        admit(&mut queue, &mut result, hits, &probe.cancel, sink);
                        queue.register(registered);
                    }
                    Event::Path(id, plan) => run.hint(&mut queue, &id, plan, sink),
                    Event::Ordinary(plans) => {
                        probe.cancel.cancel();
                        for (id, plan) in plans {
                            queue.push(&id, plan);
                        }
                        run.admit_pending(&mut queue, &mut result, &builds, sink);
                    }
                    Event::Planned(plan) => {
                        planning = false;
                        probe.cancel.cancel();

                        match plan {
                            Err(error) => {
                                if !cancellation.is_canceled() {
                                    result.operational_error = Some(error);
                                }
                                builds.cancel();
                            }
                            Ok(plan) => {
                                *refreshed = plan;
                                let planned = run.preflight.unwrap_or(refreshed);
                                if review(planned) && fail_fast {
                                    builds.cancel();
                                }
                                let checks = run.pending_checks(planned, sink);
                                complete_plan(
                                    planned,
                                    &mut queue,
                                    &checks,
                                    ready.take().unwrap(),
                                    &profiling,
                                    fail_fast,
                                );
                                run.admit_pending(&mut queue, &mut result, &builds, sink);
                                queue.finish_planning();
                                progress = metadata(sink, planned, checks);
                            }
                        }
                        ready.take();
                    }
                    Event::Finished(slot, batch) => {
                        busy[slot] = false;
                        result.merge(batch);
                        if result.should_stop(fail_fast) {
                            builds.cancel();
                        }
                    }
                }
                delay = if planning && busy.contains(&false) {
                    probe.schedule(&queue, busy.len(), |paths, cancel| {
                        let tx = send.clone();
                        scope.spawn(move || {
                            let probe = worker("registration", || run.probe(&paths, &cancel))
                                .and_then(|result| result)
                                .unwrap_or_else(|error| Probe {
                                    registered: BTreeSet::new(),
                                    hits: Err(error),
                                });
                            let _ = tx.send(Event::Probed(probe));
                        });
                    })
                } else {
                    Duration::ZERO
                };
                for (slot, active) in busy.iter_mut().enumerate() {
                    if *active || builds.is_canceled() {
                        continue;
                    }
                    let lane = priority::Lane::for_slot(parallel, slot, planning);
                    let planned = run.preflight.unwrap_or(refreshed);
                    let plans = queue.take(&planned.dependencies, lane);
                    if plans.is_empty() {
                        continue;
                    }
                    let options = run.batch_options(&plans, planned);
                    let name = if logs.is_empty() {
                        "nix-batch.log".to_owned()
                    } else {
                        format!("nix-batch-{}.log", logs.len())
                    };
                    let path = match run.allocation.prepare_log(&name) {
                        Ok(path) => path,
                        Err(e) => {
                            result.operational_error = Some(e);
                            builds.cancel();
                            break;
                        }
                    };
                    if logs.is_empty() {
                        sink.emit(ProgressEvent::BuildStarted);
                    }
                    logs.push(path.clone());
                    *active = true;
                    let tx = send.clone();
                    let token = builds.clone();
                    let progress = progress.clone();
                    scope.spawn(move || {
                        let batch = worker("build", || {
                            realize_observing_checks(
                                run.backend,
                                run.store.root(),
                                &plans,
                                options,
                                &path,
                                token,
                                &progress,
                            )
                        })
                        .unwrap_or_else(|error| BatchRealization {
                            operational_error: Some(error),
                            ..Default::default()
                        });
                        let _ = tx.send(Event::Finished(slot, batch));
                    });
                }
                if !planning && !busy.contains(&true) {
                    break;
                }
            }
            if logs.is_empty() {
                sink.emit(ProgressEvent::BuildStarted);
            }
            result.canceled = cancellation.interrupted();
            result.stopped = builds.is_canceled() && !result.canceled;
            if builds.is_canceled() || (run.background && !result.failures.is_empty()) {
                profiling.cancel();
            }
            merge_logs(&logs, &mut result);
        });
        let _ = fs::remove_dir_all(run.allocation.directory.join("cutoff-roots"));
        result
    }
}

fn merge_logs(logs: &[std::path::PathBuf], result: &mut BatchRealization) {
    for part in logs.iter().skip(1) {
        if let Err(error) = append_log(&logs[0], part) {
            result
                .operational_error
                .get_or_insert_with(|| format!("unable to retain batch log: {error}"));
        }
    }
}

fn metadata(
    sink: &ProgressSink,
    planned: &PlannedCatalog,
    checks: BTreeMap<String, Vec<String>>,
) -> ProgressSink {
    let output_metadata = planned
        .outputs_by_derivation
        .iter()
        .flat_map(|(drv, paths)| paths.iter().map(move |path| (path.clone(), drv.clone())))
        .collect();
    sink.emit(ProgressEvent::DerivationMetadataAvailable);
    for drv in checks.keys() {
        sink.work(DerivationEvent::Discovered { drv: drv.clone() });
    }
    if planned
        .plans
        .values()
        .any(|p| p.derivation.is_some() && p.outputs.is_empty())
    {
        sink.emit(ProgressEvent::DerivationMetricsIncomplete);
    }
    sink.clone().with_metadata(checks, output_metadata)
}

/// Reconcile the final store query for reused roots and clean exits.
/// A partial or failed query is never evidence of missing work.
pub struct Verification<'a> {
    pub backend: &'a dyn NixBackend,
    pub store: &'a store::RunStore,
    pub allocation: &'a store::RunAllocation,
    pub sink: &'a ProgressSink,
    pub cancel: CancellationToken,
    pub options: BatchOptions,
}

fn with_progress(
    progress: &mut ProgressReporter<impl std::io::Write>,
    events: &mpsc::Receiver<ProgressEvent>,
    work: impl FnOnce() -> Result<(), String> + Send,
) -> Result<(), String> {
    thread::scope(|scope| {
        let (done, finished) = mpsc::channel();
        scope.spawn(move || {
            let _ = done.send(worker("retry", work).and_then(|result| result));
        });
        loop {
            let result = finished.recv_timeout(Duration::from_millis(5));
            progress.drain(events);
            match result {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("retry worker disconnected".into());
                }
            }
        }
    })
}

impl Verification<'_> {
    pub fn verify(
        &self,
        checks: &[String],
        plans: &BTreeMap<String, CheckPlan>,
        batch: &mut BatchRealization,
        progress: &mut ProgressReporter<impl std::io::Write>,
        events: &mpsc::Receiver<ProgressEvent>,
    ) -> BTreeSet<String> {
        let mut valid = bloomery_check_selection::selection::validate_selected_outputs(
            self.store.root(),
            checks,
            plans,
            self.backend,
            BTreeSet::new(),
            &mut batch.operational_error,
        );
        if self.options.rebuild || batch.should_stop(true) || self.cancel.is_canceled() {
            return valid;
        }
        let mut missing = BTreeMap::new();
        for plan in checks.iter().filter_map(|id| plans.get(id)) {
            if let Some(drv) = &plan.derivation
                && (batch.successful_batches.contains_key(drv) || batch.reused.contains(drv))
                && plan.outputs.iter().any(|out| !valid.contains(out))
                && missing.insert(drv, plan.clone()).is_none()
            {
                let reason = match batch.successful_batches.get(drv) {
                    Some(name) => {
                        format!("{name} returned exit code 0 without all outputs of {drv}")
                    }
                    None => format!("Cached outputs of {drv} disappeared after admission"),
                };
                batch.notices.push(bloomery_check_support::model::Notice {
                    code: "NixRealizationRetry".into(),
                    message: format!("{reason}. Retrying once."),
                });
            }
        }
        if !missing.is_empty() {
            let roots = missing.into_values().collect::<Vec<_>>();
            progress.notice("Retrying missing Nix outputs once");
            let result = with_progress(progress, events, || self.retry(&roots, batch, &mut valid));
            if let Err(error) = result {
                batch.operational_error.get_or_insert(error);
            }
        }
        valid
    }

    fn retry(
        &self,
        plans: &[CheckPlan],
        batch: &mut BatchRealization,
        valid: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        let path = self.allocation.prepare_log("nix-retry.log")?;
        let retry = self.backend.realize_batch(
            self.store.root(),
            plans,
            self.options,
            &path,
            self.cancel.clone(),
            self.sink,
        );
        batch.merge(retry);
        append_log(&self.allocation.directory.join("logs/nix-batch.log"), &path)
            .map_err(|e| format!("unable to retain retry log: {e}"))?;
        let outputs = plans
            .iter()
            .flat_map(|p| p.outputs.iter().cloned())
            .collect::<Vec<_>>();
        for output in &outputs {
            valid.remove(output);
        }
        valid.extend(self.backend.validate_outputs(self.store.root(), &outputs)?);
        Ok(())
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-NIX-055"))]
fn admission_warns_once_and_ignores_canceled_probes() {
    let cancel = CancellationToken::new(bloomery_check_support::interrupt::InterruptFlag::new());
    let mut batch = BatchRealization::default();
    let mut queue = priority::Queue::default();
    let sink = ProgressSink::new(mpsc::channel().0, false);
    let canceled = cancel.child();
    canceled.cancel();
    admit(
        &mut queue,
        &mut batch,
        Err("canceled".into()),
        &canceled,
        &sink,
    );
    assert!(batch.notices.is_empty());
    for message in ["first", "second"] {
        admit(&mut queue, &mut batch, Err(message.into()), &cancel, &sink);
    }
    assert_eq!(batch.notices.len(), 1);
    assert!(batch.notices[0].message.contains("first"));
}
