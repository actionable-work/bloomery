//! Admit selected derivations while the formatter-approved plan is evaluated.
mod priority;

use bloomery_check_catalog::catalog::{BatchOptions, BatchRealization, CheckPlan, NixBackend};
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
    Path(String, CheckPlan),
    Planned(Result<PlannedCatalog, String>),
    Finished(usize, BatchRealization),
}

// Never delay the first launch on either slot. When Nix returns quickly
// on a warm store, give subsequent paths a chance to share a client.
fn coalesce(planning: bool, launches: usize, slots: usize, elapsed: Duration) -> Duration {
    if planning && launches >= slots {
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
    let mut file = fs::OpenOptions::new().append(true).open(destination)?;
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
    let refreshed = plan_selection(run, paths, cancel)?;
    let planned = run.preflight.unwrap_or(&refreshed);
    if run.options.fail_fast && planned.plans.values().any(|p| p.eval_error.is_some()) {
        builds.cancel();
    }
    if let Some(cell) = run.cutoff {
        cell.get_or_init(|| {
            Cutoff::lookup(
                run.backend,
                run.store,
                planned,
                run.selected,
                &run.allocation.directory.join("cutoff-roots"),
                run.jobs,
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

fn merge(result: &mut BatchRealization, batch: BatchRealization, fail_fast: bool) -> bool {
    result.failures.extend(batch.failures);
    result.dependencies.extend(batch.dependencies);
    let stopped = batch.canceled;
    result.operational_error = result.operational_error.take().or(batch.operational_error);
    stopped || result.operational_error.is_some() || (fail_fast && !result.failures.is_empty())
}

impl Realization<'_> {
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
            let mut last_launch = Instant::now();
            let mut delay = Duration::ZERO;
            loop {
                let event = if delay.is_zero() {
                    events.recv().expect("scheduler owns a sender")
                } else {
                    events.recv_timeout(delay).unwrap_or(Event::Flush)
                };
                match event {
                    Event::Flush => {}
                    Event::Path(id, plan) => {
                        if run.cutoff.is_some() && plan.cutoff.is_some() {
                            continue;
                        }
                        if let Some(drv) = &plan.derivation {
                            sink.work(DerivationEvent::Discovered { drv: drv.clone() });
                        }
                        queue.push(&id, plan);
                    }
                    Event::Planned(plan) => {
                        planning = false;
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
                                let checks = run.pending_checks(planned, sink);
                                complete_plan(
                                    planned,
                                    &mut queue,
                                    &checks,
                                    ready.take().unwrap(),
                                    &profiling,
                                    fail_fast,
                                );
                                progress = metadata(sink, planned, checks);
                            }
                        }
                        ready.take();
                    }
                    Event::Finished(slot, batch) => {
                        busy[slot] = false;
                        if merge(&mut result, batch, fail_fast) {
                            builds.cancel();
                        }
                    }
                }
                delay = if queue.is_empty() || !busy.contains(&false) || builds.is_canceled() {
                    Duration::ZERO
                } else {
                    coalesce(planning, logs.len(), busy.len(), last_launch.elapsed())
                };
                if !delay.is_zero() {
                    continue;
                }
                for (slot, active) in busy.iter_mut().enumerate() {
                    if *active || builds.is_canceled() {
                        continue;
                    }
                    let lane = match (parallel, slot, planning) {
                        (false, _, _) => priority::Lane::Serial,
                        (_, 0, _) => priority::Lane::Primary,
                        (_, _, true) => priority::Lane::Short,
                        (_, _, false) => priority::Lane::ShortPreferred,
                    };
                    let planned = run.preflight.unwrap_or(refreshed);
                    let plans = queue.take(&planned.dependencies, lane);
                    if plans.is_empty() {
                        break;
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
                    last_launch = Instant::now();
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
            for part in logs.iter().skip(1) {
                if let Err(error) = append_log(&logs[0], part) {
                    result
                        .operational_error
                        .get_or_insert_with(|| format!("unable to retain batch log: {error}"));
                }
            }
        });
        let _ = fs::remove_dir_all(run.allocation.directory.join("cutoff-roots"));
        result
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
