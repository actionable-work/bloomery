use crate::model::{BuildTiming, Outcome};
use bloomery_cli_output::TransientLine;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A normalized progress event. Check finalization and derivation work share
/// one channel so a single consumer owns ordering and rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressEvent {
    BuildStarted,
    CheckFinalized {
        id: String,
        outcome: Outcome,
    },
    /// Structured Nix metadata became available even though the request did no
    /// derivation work (for example an all-store-hit request).
    DerivationMetadataAvailable,
    /// Structured information is missing, malformed, or insufficient, so the
    /// derivation metrics must stay unknown rather than displaying invented
    /// counts. This latches for the rest of the run.
    DerivationMetricsIncomplete,
    Work(DerivationEvent),
    /// Builds a Nix client has running, and builds it holds back because no
    /// build user is free. Each client reports its own absolute levels.
    Activity {
        source: u64,
        running: usize,
        waiting: usize,
    },
}

/// A normalized observation about one derivation's realization work. Not every
/// backend produces every variant; unavailable information is omitted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum DerivationEvent {
    Discovered {
        drv: String,
    },
    BuildStarted {
        drv: String,
    },
    BuildSucceeded {
        drv: String,
    },
    BuildFailed {
        drv: String,
    },
    BuildCanceled {
        drv: String,
    },
    SubstituteStarted {
        drv: String,
        outstanding: usize,
    },
    SubstituteProgress {
        drv: String,
        outstanding: usize,
    },
    SubstituteSucceeded {
        drv: String,
    },
    SubstituteFallback {
        drv: String,
    },
    StoreReused {
        drv: String,
    },
    OutputsValid {
        drv: String,
    },
    /// Outputs are confirmed absent, so the derivation waits for a build.
    NeedsBuild {
        drv: String,
    },
}

#[derive(Default)]
pub struct TestTimings {
    pub by_derivation: BTreeMap<String, Vec<TestTiming>>,
    pub incomplete: bool,
}

pub struct TestTiming {
    pub plain_runner: bool,
    pub cpu_time_ms: Option<u64>,
    pub kind: String,
    pub source: String,
    pub test: Option<String>,
    pub tags: Vec<String>,
    pub status: String,
    pub duration_ms: f64,
}

/// Cloneable, thread-safe event sink used by the Nix backend and the scheduler.
/// Retained runs collect build timings independently of live event delivery.
#[derive(Clone)]
pub struct ProgressSink {
    run_start: Option<Instant>,
    tests: Arc<Mutex<TestTimings>>,
    timings: Arc<Mutex<BTreeMap<String, BuildTiming>>>,
    sender: Arc<Mutex<mpsc::Sender<ProgressEvent>>>,
    enabled: bool,
    checks: Arc<BTreeMap<String, Vec<String>>>,
    outputs: Arc<BTreeMap<String, String>>,
    /// Derivations whose outputs were reused before the check mapping existed.
    reused: Arc<Mutex<BTreeSet<String>>>,
}

impl ProgressSink {
    pub fn new(sender: mpsc::Sender<ProgressEvent>, enabled: bool) -> Self {
        Self {
            sender: Arc::new(Mutex::new(sender)),
            run_start: None,
            tests: Arc::default(),
            timings: Arc::default(),
            enabled,
            checks: Arc::new(BTreeMap::new()),
            outputs: Arc::new(BTreeMap::new()),
            reused: Arc::default(),
        }
    }

    pub fn with_run_start(mut self, start: Instant) -> Self {
        self.run_start = Some(start);
        self
    }

    pub fn collects_activity(&self) -> bool {
        self.enabled || self.run_start.is_some()
    }

    pub fn record_test(&self, drv: &str, timing: Option<TestTiming>) {
        if self.run_start.is_none() || !self.checks.contains_key(drv) {
            return;
        }
        if let Ok(mut tests) = self.tests.lock() {
            if let Some(timing) = timing {
                tests
                    .by_derivation
                    .entry(drv.to_owned())
                    .or_default()
                    .push(timing);
            } else {
                tests.incomplete = true;
            }
        }
    }

    pub fn has_test_results(&self, drv: &str) -> bool {
        self.tests
            .lock()
            .is_ok_and(|tests| tests.by_derivation.contains_key(drv))
    }

    pub fn take_test_timings(&self) -> TestTimings {
        self.tests
            .lock()
            .map(|mut tests| std::mem::take(&mut *tests))
            .unwrap_or_else(|_| TestTimings {
                incomplete: true,
                ..Default::default()
            })
    }

    pub fn record_build(&self, drv: String, start: Instant) {
        if let Some(origin) = self.run_start
            && let Ok(mut timings) = self.timings.lock()
        {
            timings.insert(
                drv.clone(),
                BuildTiming {
                    build_outcome: Outcome::NotRun,
                    derivation: Some(drv),
                    started_ms: start.duration_since(origin).as_millis() as u64,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
            );
        }
    }

    pub fn timing(&self, drv: &str) -> Option<BuildTiming> {
        self.timings.lock().ok()?.get(drv).cloned()
    }

    pub fn with_metadata(
        mut self,
        checks: BTreeMap<String, Vec<String>>,
        outputs: BTreeMap<String, String>,
    ) -> Self {
        self.checks = Arc::new(checks);
        self.outputs = Arc::new(outputs);
        // Reuse seen before the mapping existed completes its checks now.
        let early = self
            .reused
            .lock()
            .map(|mut reused| std::mem::take(&mut *reused))
            .unwrap_or_default();
        for drv in early {
            self.finalize_checks(&drv);
        }
        self
    }

    pub fn output_metadata(&self) -> BTreeMap<String, String> {
        self.outputs.as_ref().clone()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn emit(&self, event: ProgressEvent) {
        if !self.enabled {
            return;
        }
        // A disconnected consumer disables delivery; it must never abort work.
        if let Ok(sender) = self.sender.lock() {
            let _ = sender.send(event);
        }
    }

    pub fn work(&self, event: DerivationEvent) {
        let completes = match &event {
            DerivationEvent::OutputsValid { drv } | DerivationEvent::StoreReused { drv } => {
                Some(drv.clone())
            }
            _ => None,
        };
        if let DerivationEvent::StoreReused { drv } = &event
            && !self.checks.contains_key(drv)
            && let Ok(mut reused) = self.reused.lock()
        {
            reused.insert(drv.clone());
        }
        self.emit(ProgressEvent::Work(event));
        if let Some(drv) = completes {
            self.finalize_checks(&drv);
        }
    }

    fn finalize_checks(&self, drv: &str) {
        for id in self.checks.get(drv).cloned().into_iter().flatten() {
            self.emit(ProgressEvent::CheckFinalized {
                id,
                outcome: Outcome::Passed,
            });
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DerivationWork {
    /// Known from the plan; store validity is not confirmed yet.
    Pending,
    /// Confirmed absent from the store and waiting for a build slot.
    Unbuilt,
    /// Outputs became valid during realization, before activity was observed.
    Validated,
    Build {
        succeeded: bool,
    },
    Substitute {
        outstanding: usize,
    },
    Cached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub checks_complete: usize,
    pub checks_total: usize,
    pub built: Option<usize>,
    pub to_confirm: Option<usize>,
    pub to_build: Option<usize>,
    pub cached: Option<usize>,
    pub to_fetch: Option<usize>,
    pub total: Option<usize>,
    /// Builds running now, and builds waiting for a free build user.
    pub running: usize,
    pub waiting: usize,
}

/// Pure run-scoped reducer. It owns exactly-once check completion and
/// deduplicated derivation work accounting. It never performs I/O.
pub struct ProgressReducer {
    checks_total: usize,
    finalized: BTreeMap<String, Outcome>,
    derivations: BTreeMap<String, DerivationWork>,
    work_known: bool,
    work_incomplete: bool,
    activity: BTreeMap<u64, (usize, usize)>,
}

impl ProgressReducer {
    /// `checks_total` is the fixed, deduplicated, prerequisite-expanded
    /// selection count. Derivation metrics stay unknown until structured
    /// information arrives, except for static-only runs which are known to be
    /// zero.
    pub fn new(checks_total: usize, has_nix_checks: bool) -> Self {
        Self {
            checks_total,
            finalized: BTreeMap::new(),
            derivations: BTreeMap::new(),
            work_known: !has_nix_checks,
            work_incomplete: false,
            activity: BTreeMap::new(),
        }
    }

    pub fn apply(&mut self, event: ProgressEvent) {
        match event {
            ProgressEvent::BuildStarted => {}
            ProgressEvent::CheckFinalized { id, outcome } => {
                // A finalized check counts once. Re-finalization reconciles the
                // recorded outcome (for example a later blocked classification)
                // without changing the completion count.
                self.finalized.insert(id, outcome);
            }
            ProgressEvent::DerivationMetadataAvailable => {
                if !self.work_incomplete {
                    self.work_known = true;
                }
            }
            ProgressEvent::DerivationMetricsIncomplete => {
                // Unknown information can never be repaired into proven zero.
                self.work_incomplete = true;
                self.work_known = false;
            }
            ProgressEvent::Work(event) => {
                if !self.work_incomplete {
                    self.work_known = true;
                }
                self.apply_work(event);
            }
            ProgressEvent::Activity {
                source,
                running,
                waiting,
            } => {
                if running == 0 && waiting == 0 {
                    self.activity.remove(&source);
                } else {
                    self.activity.insert(source, (running, waiting));
                }
            }
        }
    }

    fn apply_work(&mut self, event: DerivationEvent) {
        match event {
            DerivationEvent::Discovered { drv } => {
                self.derivations
                    .entry(drv)
                    .or_insert(DerivationWork::Pending);
            }
            DerivationEvent::BuildStarted { drv } => {
                if self.derivations.get(&drv) == Some(&DerivationWork::Validated) {
                    self.derivations
                        .insert(drv, DerivationWork::Build { succeeded: true });
                    return;
                }
                if !matches!(
                    self.derivations.get(&drv),
                    Some(DerivationWork::Build { succeeded: true } | DerivationWork::Cached)
                ) {
                    self.derivations
                        .insert(drv, DerivationWork::Build { succeeded: false });
                }
            }
            DerivationEvent::BuildSucceeded { drv } => {
                if self.derivations.get(&drv) != Some(&DerivationWork::Cached) {
                    self.derivations
                        .insert(drv, DerivationWork::Build { succeeded: true });
                }
            }
            DerivationEvent::BuildFailed { drv } | DerivationEvent::BuildCanceled { drv } => {
                // Successful evidence is never downgraded by a stale failure.
                if !matches!(
                    self.derivations.get(&drv),
                    Some(DerivationWork::Build { succeeded: true } | DerivationWork::Cached)
                ) {
                    self.derivations
                        .insert(drv, DerivationWork::Build { succeeded: false });
                }
            }
            DerivationEvent::SubstituteStarted { drv, outstanding } => {
                self.start_substitution(drv, outstanding);
            }
            DerivationEvent::SubstituteProgress { drv, outstanding } => {
                if let Some(DerivationWork::Substitute {
                    outstanding: current,
                }) = self.derivations.get_mut(&drv)
                    && *current > 0
                {
                    *current = outstanding;
                }
            }
            DerivationEvent::SubstituteSucceeded { drv } => {
                if self.derivations.get(&drv) != Some(&DerivationWork::Cached) {
                    self.derivations
                        .insert(drv, DerivationWork::Substitute { outstanding: 0 });
                }
            }
            DerivationEvent::SubstituteFallback { drv } => {
                if !matches!(
                    self.derivations.get(&drv),
                    Some(DerivationWork::Build { succeeded: true } | DerivationWork::Cached)
                ) {
                    self.derivations
                        .insert(drv, DerivationWork::Build { succeeded: false });
                }
            }
            DerivationEvent::NeedsBuild { drv } => {
                if matches!(
                    self.derivations.get(&drv),
                    None | Some(DerivationWork::Pending)
                ) {
                    self.derivations.insert(drv, DerivationWork::Unbuilt);
                }
            }
            DerivationEvent::StoreReused { drv } => {
                self.derivations.insert(drv, DerivationWork::Cached);
            }
            DerivationEvent::OutputsValid { drv } => {
                let work = match self.derivations.get(&drv) {
                    Some(DerivationWork::Build { .. }) => DerivationWork::Build { succeeded: true },
                    Some(DerivationWork::Cached | DerivationWork::Substitute { .. }) => {
                        DerivationWork::Cached
                    }
                    _ => DerivationWork::Validated,
                };
                self.derivations.insert(drv, work);
            }
        }
    }

    fn start_substitution(&mut self, drv: String, outstanding: usize) {
        match self.derivations.get(&drv) {
            // Completed or cached work is never downgraded by a duplicate.
            Some(DerivationWork::Build { succeeded: true })
            | Some(DerivationWork::Cached)
            | Some(DerivationWork::Validated)
            | Some(DerivationWork::Substitute { outstanding: 0 }) => {}
            _ => {
                self.derivations
                    .insert(drv, DerivationWork::Substitute { outstanding });
            }
        }
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        let (built, to_confirm, to_build, cached, to_fetch, total) = if self.work_known {
            let mut built = 0;
            let mut to_confirm = 0;
            let mut to_build = 0;
            let mut cached = 0;
            let mut to_fetch = 0;
            for work in self.derivations.values() {
                match work {
                    DerivationWork::Build { succeeded: true } => built += 1,
                    DerivationWork::Pending => to_confirm += 1,
                    DerivationWork::Unbuilt | DerivationWork::Build { succeeded: false } => {
                        to_build += 1
                    }
                    DerivationWork::Substitute { outstanding: 0 } => cached += 1,
                    DerivationWork::Cached | DerivationWork::Validated => cached += 1,
                    DerivationWork::Substitute { outstanding } => {
                        let _ = outstanding;
                        to_fetch += 1;
                    }
                }
            }
            let total = built + to_confirm + to_build + cached + to_fetch;
            (
                Some(built),
                Some(to_confirm),
                Some(to_build),
                Some(cached),
                Some(to_fetch),
                Some(total),
            )
        } else {
            (None, None, None, None, None, None)
        };
        ProgressSnapshot {
            checks_complete: self.finalized.len().min(self.checks_total),
            checks_total: self.checks_total,
            built,
            to_confirm,
            to_build,
            cached,
            to_fetch,
            total,
            running: self.activity.values().map(|level| level.0).sum(),
            waiting: self.activity.values().map(|level| level.1).sum(),
        }
    }

    #[cfg(test)]
    fn final_outcome(&self, id: &str) -> Option<Outcome> {
        self.finalized.get(id).copied()
    }
}

pub struct PlainUpdate {
    pub stage: Option<&'static str>,
    pub snapshot: ProgressSnapshot,
    pub failed: usize,
}

/// Owns the reducer and publishes its snapshots to the selected renderer.
pub struct ProgressReporter<W: Write> {
    reducer: ProgressReducer,
    line: TransientLine<W>,
    plain: Option<mpsc::Sender<PlainUpdate>>,
    dirty: bool,
    width: usize,
}

impl<W: Write> ProgressReporter<W> {
    pub fn new(
        reducer: ProgressReducer,
        writer: W,
        enabled: bool,
        width: usize,
        styled: bool,
    ) -> Self {
        Self {
            reducer,
            plain: None,
            dirty: false,
            line: TransientLine::new(writer, enabled, width, styled),
            width,
        }
    }

    pub fn with_plain(mut self, sender: Option<mpsc::Sender<PlainUpdate>>) -> Self {
        self.plain = sender;
        self
    }

    pub fn stage(&self, stage: &'static str) {
        self.publish(Some(stage));
    }

    fn publish(&self, stage: Option<&'static str>) {
        if let Some(sender) = &self.plain {
            let _ = sender.send(PlainUpdate {
                stage,
                snapshot: self.reducer.snapshot(),
                failed: self
                    .reducer
                    .finalized
                    .values()
                    .filter(|&&outcome| outcome == Outcome::Failed)
                    .count(),
            });
        }
    }

    pub fn start(&mut self) {
        let text = format_progress_snapshot(&self.reducer.snapshot(), self.width);
        self.line.update(&text);
    }

    pub fn apply(&mut self, event: ProgressEvent) {
        if event == ProgressEvent::BuildStarted {
            self.stage("build");
            return;
        }
        let check_completed = matches!(event, ProgressEvent::CheckFinalized { .. });
        self.reducer.apply(event);
        self.dirty = true;
        if check_completed && self.plain.is_none() {
            self.refresh();
        }
    }

    pub fn notice(&mut self, message: &'static str) {
        self.stage(message);
        self.line.notice(message);
    }

    pub fn watch(
        &mut self,
        tracker: &crate::scheduler::WorkerTracker,
        events: &mpsc::Receiver<ProgressEvent>,
    ) {
        while !tracker.wait_timeout(std::time::Duration::from_millis(5)) {
            self.drain(events);
        }
        self.drain(events);
    }

    pub fn drain(&mut self, events: &mpsc::Receiver<ProgressEvent>) {
        while let Ok(event) = events.try_recv() {
            self.apply(event);
        }
        self.refresh();
    }

    pub fn refresh(&mut self) {
        if self.plain.is_some() {
            if self.dirty {
                self.publish(None);
                self.dirty = false;
            }
            return;
        }
        let text = format_progress_snapshot(&self.reducer.snapshot(), self.width);
        self.line.update(&text);
    }

    pub fn is_enabled(&self) -> bool {
        self.plain.is_some() || self.line.is_enabled()
    }

    /// Final work metrics. Unfinished work remains visible as pending after
    /// failure or cancellation; check outcome counts appear in the summary.
    pub fn final_metrics(&self) -> String {
        format_work_metrics(&self.reducer.snapshot(), self.width)
    }

    /// Clear the transient line before any final summary, error, or
    /// interruption report.
    pub fn finish(&mut self) {
        self.refresh();
        self.line.clear();
    }
}

fn metric(value: Option<usize>) -> String {
    value.map_or_else(|| "?".to_owned(), |value| value.to_string())
}

/// Render a snapshot into one line, choosing shorter label forms before the
/// terminal width is exceeded so a replacement never wraps or accumulates.
fn format_progress_snapshot(snapshot: &ProgressSnapshot, width: usize) -> String {
    let complete = snapshot.checks_complete;
    let total = snapshot.checks_total;
    let built = metric(snapshot.built);
    let to_confirm = metric(snapshot.to_confirm);
    let to_build = metric(snapshot.to_build);
    let cached = metric(snapshot.cached);
    let to_fetch = metric(snapshot.to_fetch);
    let known = metric(snapshot.total);
    // Machine load, shown only while builds run or wait for a build user.
    let (running, waiting) = (snapshot.running, snapshot.waiting);
    let load = if running + waiting > 0 {
        format!(" \u{b7} running {running} \u{b7} waiting for user {waiting}")
    } else {
        String::new()
    };
    let short_load = if running + waiting > 0 {
        format!(" r{running} w{waiting}")
    } else {
        String::new()
    };
    let candidates = [
        format!(
            "checks {complete}/{total} complete \u{b7} built {built} \u{b7} to confirm {to_confirm} \u{b7} to build {to_build}{load} \u{b7} cached {cached} \u{b7} to fetch {to_fetch} \u{b7} known total {known}"
        ),
        format!(
            "checks {complete}/{total} \u{b7} built {built} \u{b7} confirm {to_confirm} \u{b7} build {to_build}{load} \u{b7} cached {cached} \u{b7} fetch {to_fetch} \u{b7} total {known}"
        ),
        format!(
            "checks {complete}/{total} \u{b7} b{built} \u{b7} tc{to_confirm} \u{b7} tb{to_build}{short_load} \u{b7} c{cached} \u{b7} tf{to_fetch} \u{b7} T{known}"
        ),
        format!(
            "{complete}/{total} b{built} tc{to_confirm} tb{to_build}{short_load} c{cached} tf{to_fetch} T{known}"
        ),
        format!("checks {complete}/{total}"),
        format!("{complete}/{total}"),
        format!("{complete}"),
    ];
    for candidate in &candidates {
        if candidate.chars().count() <= width.max(1) {
            return candidate.clone();
        }
    }
    candidates.last().cloned().unwrap_or_default()
}

/// Final work accounting, including unfinished work when it remains.
fn format_work_metrics(snapshot: &ProgressSnapshot, width: usize) -> String {
    let built = metric(snapshot.built);
    let cached = metric(snapshot.cached);
    let known = metric(snapshot.total);
    let pending = snapshot
        .to_confirm
        .zip(snapshot.to_build)
        .zip(snapshot.to_fetch)
        .map(|((confirm, build), fetch)| confirm + build + fetch);
    let pending = pending
        .filter(|count| *count > 0)
        .map(|count| format!(" · pending {count}"))
        .unwrap_or_default();
    let candidates = [
        format!("built {built} \u{b7} cached {cached}{pending} \u{b7} total {known}"),
        format!("built {built} \u{b7} cached {cached}{pending} \u{b7} T{known}"),
        format!("b{built} \u{b7} c{cached}{pending} \u{b7} T{known}"),
        format!("b{built} c{cached}{pending} T{known}"),
    ];
    for candidate in &candidates {
        if candidate.chars().count() <= width.max(1) {
            return candidate.clone();
        }
    }
    candidates.last().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{
        DerivationEvent, ProgressEvent, ProgressReducer, ProgressReporter, ProgressSink,
        ProgressSnapshot as Snapshot, format_progress_snapshot,
    };
    use crate::model::Outcome;
    use std::collections::BTreeMap;
    use std::sync::mpsc;

    fn reducer(checks: usize) -> ProgressReducer {
        ProgressReducer::new(checks, true)
    }

    fn derivation(reducer: &mut ProgressReducer, event: DerivationEvent) {
        reducer.apply(ProgressEvent::Work(event));
    }

    fn check(reducer: &mut ProgressReducer, id: &str, outcome: Outcome) {
        reducer.apply(ProgressEvent::CheckFinalized {
            id: id.to_owned(),
            outcome,
        });
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-008"))]
    fn the_denominator_is_fixed_and_includes_prerequisites() {
        let mut reducer = ProgressReducer::new(3, false);
        assert_eq!(reducer.snapshot().checks_total, 3);
        check(&mut reducer, "static:structure", Outcome::Passed);
        derivation(
            &mut reducer,
            DerivationEvent::BuildSucceeded {
                drv: "/nix/store/a.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().checks_total, 3);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-009"))]
    fn every_terminal_outcome_advances_completion_exactly_once() {
        let mut reducer = reducer(6);
        assert_eq!(reducer.snapshot().checks_complete, 0);
        for (index, outcome) in [
            Outcome::Passed,
            Outcome::Failed,
            Outcome::Blocked,
            Outcome::Canceled,
            Outcome::NotRun,
            Outcome::Passed,
        ]
        .into_iter()
        .enumerate()
        {
            check(&mut reducer, &format!("check-{index}"), outcome);
        }
        assert_eq!(reducer.snapshot().checks_complete, 6);
        // Duplicate finalization does not double count.
        check(&mut reducer, "check-0", Outcome::Failed);
        assert_eq!(reducer.snapshot().checks_complete, 6);
        assert_eq!(reducer.final_outcome("check-0"), Some(Outcome::Failed));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-010"))]
    fn queued_or_running_checks_remain_incomplete() {
        let reducer = reducer(4);
        assert_eq!(reducer.snapshot().checks_complete, 0);
        // Only explicit finalization advances the counter.
        let mut reducer = reducer;
        check(&mut reducer, "queued", Outcome::NotRun);
        assert_eq!(reducer.snapshot().checks_complete, 1);
        assert_eq!(reducer.snapshot().checks_total, 4);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-008"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-009"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-010"))]
    fn the_formatter_gate_is_a_fixed_completion_unit() {
        // The caller includes format:workspace in the fixed denominator.
        let mut reducer = ProgressReducer::new(3, false);
        assert_eq!(reducer.snapshot().checks_total, 3);
        assert_eq!(reducer.snapshot().checks_complete, 0);
        check(&mut reducer, "format:workspace", Outcome::Passed);
        assert_eq!(reducer.snapshot().checks_complete, 1);
        check(&mut reducer, "static:structure", Outcome::Passed);
        check(&mut reducer, "static:traceability", Outcome::Passed);
        assert_eq!(reducer.snapshot().checks_complete, 3);
        assert_eq!(
            reducer.final_outcome("format:workspace"),
            Some(Outcome::Passed)
        );
        // Re-finalizing the formatter gate never double counts.
        check(&mut reducer, "format:workspace", Outcome::Failed);
        assert_eq!(reducer.snapshot().checks_complete, 3);
        assert_eq!(reducer.snapshot().checks_total, 3);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-011"))]
    fn alias_checks_retain_separate_completion_units() {
        let mut reducer = reducer(2);
        derivation(
            &mut reducer,
            DerivationEvent::BuildStarted {
                drv: "/nix/store/shared.drv".to_owned(),
            },
        );
        check(&mut reducer, "nix:x86_64-linux:alias-a", Outcome::Passed);
        check(&mut reducer, "nix:x86_64-linux:alias-b", Outcome::Passed);
        assert_eq!(reducer.snapshot().checks_complete, 2);
        // One shared derivation contributes one build work unit.
        assert_eq!(reducer.snapshot().to_build, Some(1));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-012"))]
    fn shared_dependencies_are_deduplicated_by_canonical_derivation_path() {
        let mut reducer = reducer(2);
        for drv in [
            "/nix/store/shared.drv",
            "/nix/store/shared.drv",
            "/nix/store/shared.drv",
        ] {
            derivation(
                &mut reducer,
                DerivationEvent::BuildStarted {
                    drv: drv.to_owned(),
                },
            );
        }
        assert_eq!(
            reducer.snapshot(),
            Snapshot {
                checks_complete: 0,
                checks_total: 2,
                built: Some(0),
                to_confirm: Some(0),
                to_build: Some(1),
                cached: Some(0),
                to_fetch: Some(0),
                total: Some(1),
                running: 0,
                waiting: 0,
            }
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-013"))]
    fn built_counts_require_successful_completion() {
        let mut reducer = reducer(1);
        derivation(
            &mut reducer,
            DerivationEvent::BuildStarted {
                drv: "/nix/store/a.drv".to_owned(),
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::BuildFailed {
                drv: "/nix/store/a.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().built, Some(0));
        assert_eq!(reducer.snapshot().to_build, Some(1));
        derivation(
            &mut reducer,
            DerivationEvent::BuildSucceeded {
                drv: "/nix/store/a.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().built, Some(1));
        assert_eq!(reducer.snapshot().to_build, Some(0));
        // A stale failure does not erase success.
        derivation(
            &mut reducer,
            DerivationEvent::BuildFailed {
                drv: "/nix/store/a.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().built, Some(1));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-014"))]
    fn unfinished_builds_remain_outstanding() {
        let mut reducer = reducer(3);
        for drv in [
            "/nix/store/active.drv",
            "/nix/store/failed.drv",
            "/nix/store/canceled.drv",
        ] {
            derivation(
                &mut reducer,
                DerivationEvent::BuildStarted {
                    drv: drv.to_owned(),
                },
            );
            derivation(
                &mut reducer,
                DerivationEvent::Discovered {
                    drv: drv.to_owned(),
                },
            );
        }
        derivation(
            &mut reducer,
            DerivationEvent::BuildFailed {
                drv: "/nix/store/failed.drv".to_owned(),
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::BuildCanceled {
                drv: "/nix/store/canceled.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().to_build, Some(3));
        assert_eq!(reducer.snapshot().built, Some(0));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-015"))]
    fn cached_counts_require_every_required_output() {
        let mut reducer = reducer(1);
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteStarted {
                drv: "/nix/store/multi.drv".to_owned(),
                outstanding: 2,
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteProgress {
                drv: "/nix/store/multi.drv".to_owned(),
                outstanding: 1,
            },
        );
        assert_eq!(reducer.snapshot().cached, Some(0));
        assert_eq!(reducer.snapshot().to_fetch, Some(1));
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteSucceeded {
                drv: "/nix/store/multi.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().cached, Some(1));
        assert_eq!(reducer.snapshot().to_fetch, Some(0));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-016"))]
    fn outstanding_substitutions_remain_visible_once_per_derivation() {
        let mut reducer = reducer(1);
        for _ in 0..3 {
            derivation(
                &mut reducer,
                DerivationEvent::SubstituteStarted {
                    drv: "/nix/store/pending.drv".to_owned(),
                    outstanding: 4,
                },
            );
        }
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteProgress {
                drv: "/nix/store/pending.drv".to_owned(),
                outstanding: 2,
            },
        );
        assert_eq!(reducer.snapshot().to_fetch, Some(1));
        assert_eq!(reducer.snapshot().total, Some(1));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-017"))]
    fn substitution_fallback_reclassifies_without_duplicating() {
        let mut reducer = reducer(1);
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteStarted {
                drv: "/nix/store/fallback.drv".to_owned(),
                outstanding: 1,
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteFallback {
                drv: "/nix/store/fallback.drv".to_owned(),
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::BuildStarted {
                drv: "/nix/store/fallback.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().to_fetch, Some(0));
        assert_eq!(reducer.snapshot().cached, Some(0));
        assert_eq!(reducer.snapshot().to_build, Some(1));
        assert_eq!(reducer.snapshot().total, Some(1));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-018"))]
    fn known_total_partitions_discovered_work_and_grows_incrementally() {
        let mut reducer = reducer(1);
        derivation(
            &mut reducer,
            DerivationEvent::BuildSucceeded {
                drv: "/nix/store/built.drv".to_owned(),
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::BuildStarted {
                drv: "/nix/store/active.drv".to_owned(),
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteSucceeded {
                drv: "/nix/store/cached.drv".to_owned(),
            },
        );
        derivation(
            &mut reducer,
            DerivationEvent::SubstituteStarted {
                drv: "/nix/store/fetch.drv".to_owned(),
                outstanding: 1,
            },
        );
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.total, Some(4));
        assert_eq!(
            snapshot.built.unwrap()
                + snapshot.to_build.unwrap()
                + snapshot.cached.unwrap()
                + snapshot.to_fetch.unwrap(),
            4
        );
        // Newly discovered work grows the known total.
        derivation(
            &mut reducer,
            DerivationEvent::Discovered {
                drv: "/nix/store/late.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().total, Some(5));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-019"))]
    fn existing_store_reuse_counts_as_cached_once_and_resists_stale_events() {
        let mut reducer = reducer(1);
        derivation(
            &mut reducer,
            DerivationEvent::Discovered {
                drv: "/nix/store/reused.drv".to_owned(),
            },
        );
        assert_eq!(reducer.snapshot().total, Some(1));
        derivation(
            &mut reducer,
            DerivationEvent::StoreReused {
                drv: "/nix/store/reused.drv".to_owned(),
            },
        );
        // Duplicate and stale observations for a locally valid derivation
        // cannot remove it from the total or reclassify it as active work.
        for event in [
            DerivationEvent::StoreReused {
                drv: "/nix/store/reused.drv".to_owned(),
            },
            DerivationEvent::BuildStarted {
                drv: "/nix/store/reused.drv".to_owned(),
            },
            DerivationEvent::SubstituteStarted {
                drv: "/nix/store/reused.drv".to_owned(),
                outstanding: 1,
            },
            DerivationEvent::SubstituteFallback {
                drv: "/nix/store/reused.drv".to_owned(),
            },
        ] {
            derivation(&mut reducer, event);
        }
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.total, Some(1));
        assert_eq!(snapshot.built, Some(0));
        assert_eq!(snapshot.to_build, Some(0));
        assert_eq!(snapshot.cached, Some(1));
        assert_eq!(snapshot.to_fetch, Some(0));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-020"))]
    fn unavailable_metrics_stay_unknown_until_structured_information_arrives() {
        let mut reducer = ProgressReducer::new(1, true);
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.built, None);
        assert_eq!(snapshot.total, None);
        assert_eq!(
            format_progress_snapshot(&snapshot, 200),
            "checks 0/1 complete \u{b7} built ? \u{b7} to confirm ? \u{b7} to build ? \u{b7} cached ? \u{b7} to fetch ? \u{b7} known total ?"
        );

        // An all-store-hit request publishes metadata with no derivation work.
        reducer.apply(ProgressEvent::DerivationMetadataAvailable);
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.built, Some(0));
        assert_eq!(snapshot.total, Some(0));
        assert_eq!(
            format_progress_snapshot(&snapshot, 200),
            "checks 0/1 complete \u{b7} built 0 \u{b7} to confirm 0 \u{b7} to build 0 \u{b7} cached 0 \u{b7} to fetch 0 \u{b7} known total 0"
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-021"))]
    fn static_only_runs_report_known_zero_derivation_work() {
        let reducer = ProgressReducer::new(2, false);
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.built, Some(0));
        assert_eq!(snapshot.to_build, Some(0));
        assert_eq!(snapshot.cached, Some(0));
        assert_eq!(snapshot.to_fetch, Some(0));
        assert_eq!(snapshot.total, Some(0));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-020"))]
    fn incomplete_structured_information_latches_metrics_unknown() {
        let mut reducer = ProgressReducer::new(1, true);
        reducer.apply(ProgressEvent::DerivationMetadataAvailable);
        assert_eq!(reducer.snapshot().total, Some(0));
        // Incompleteness overrides proven zero and cannot be repaired by later
        // optimistic observations during the same run.
        reducer.apply(ProgressEvent::DerivationMetricsIncomplete);
        assert_eq!(reducer.snapshot().built, None);
        assert_eq!(reducer.snapshot().total, None);
        reducer.apply(ProgressEvent::Work(DerivationEvent::BuildStarted {
            drv: "/nix/store/late.drv".to_owned(),
        }));
        reducer.apply(ProgressEvent::DerivationMetadataAvailable);
        assert_eq!(reducer.snapshot().built, None);
        assert_eq!(reducer.snapshot().total, None);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-024"))]
    fn the_initial_snapshot_renders_once_and_unchanged_snapshots_do_not() {
        let mut output = Vec::new();
        {
            let mut reporter =
                ProgressReporter::new(ProgressReducer::new(2, true), &mut output, true, 200, false);
            reporter.start();
            // Re-rendering the unchanged initial tuple writes nothing.
            reporter.start();
            reporter.apply(ProgressEvent::CheckFinalized {
                id: "static:structure".to_owned(),
                outcome: Outcome::Passed,
            });
            reporter.refresh();
        }
        let text = String::from_utf8(output).expect("UTF-8");
        assert_eq!(text.matches("checks 0/2").count(), 1);
        assert_eq!(text.matches("checks 1/2").count(), 1);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-024"))]
    fn derivation_event_bursts_are_rendered_once_per_refresh() {
        let mut output = Vec::new();
        {
            let mut reporter =
                ProgressReporter::new(ProgressReducer::new(1, true), &mut output, true, 200, false);
            reporter.start();
            for index in 0..5000 {
                reporter.apply(ProgressEvent::Work(DerivationEvent::StoreReused {
                    drv: format!("/nix/store/{index}.drv"),
                }));
            }
            reporter.refresh();
        }
        let text = String::from_utf8(output).expect("UTF-8");
        assert_eq!(text.matches("checks 0/1").count(), 2);
        assert!(text.contains("cached 5000"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-013"))]
    fn valid_outputs_and_delayed_build_activity_count_as_built() {
        let mut reducer = reducer(1);
        let drv = "/nix/store/check.drv".to_owned();
        derivation(
            &mut reducer,
            DerivationEvent::Discovered { drv: drv.clone() },
        );
        derivation(
            &mut reducer,
            DerivationEvent::OutputsValid { drv: drv.clone() },
        );
        derivation(&mut reducer, DerivationEvent::BuildStarted { drv });
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.built, Some(1));
        assert_eq!(snapshot.cached, Some(0));
        assert_eq!(snapshot.total, Some(1));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-030"))]
    fn final_metrics_explain_unfinished_work_after_failure() {
        let mut reporter = ProgressReporter::new(reducer(1), Vec::new(), true, 200, false);
        reporter.apply(ProgressEvent::Work(DerivationEvent::BuildFailed {
            drv: "/nix/store/failed.drv".to_owned(),
        }));
        assert_eq!(
            reporter.final_metrics(),
            "built 0 · cached 0 · pending 1 · total 1"
        );
    }

    #[test]
    fn snapshot_formatting_prefers_full_labels_and_shrinks_before_wrapping() {
        let snapshot = Snapshot {
            checks_complete: 3,
            checks_total: 12,
            built: Some(8),
            to_confirm: Some(3),
            to_build: Some(4),
            cached: Some(16),
            to_fetch: Some(2),
            total: Some(30),
            running: 0,
            waiting: 0,
        };
        let full = format_progress_snapshot(&snapshot, 200);
        assert_eq!(
            full,
            "checks 3/12 complete \u{b7} built 8 \u{b7} to confirm 3 \u{b7} to build 4 \u{b7} cached 16 \u{b7} to fetch 2 \u{b7} known total 30"
        );
        for width in [79, 60, 40, 20, 6, 3, 1] {
            let rendered = format_progress_snapshot(&snapshot, width);
            assert!(
                rendered.chars().count() <= width.max(1),
                "width {width} produced {rendered:?}"
            );
        }
        // A very wide terminal keeps the complete labels.
        assert!(format_progress_snapshot(&snapshot, 200).contains("known total 30"));
    }

    #[test]
    fn progress_sink_delivers_events_and_tolerates_a_dropped_consumer() {
        let (sender, receiver) = mpsc::channel();
        let sink = ProgressSink::new(sender, true);
        sink.work(DerivationEvent::BuildStarted {
            drv: "/nix/store/a.drv".to_owned(),
        });
        assert_eq!(
            receiver.recv().expect("event"),
            ProgressEvent::Work(DerivationEvent::BuildStarted {
                drv: "/nix/store/a.drv".to_owned(),
            })
        );
        drop(receiver);
        // Emitting after the consumer exits must not panic.
        sink.work(DerivationEvent::BuildFailed {
            drv: "/nix/store/a.drv".to_owned(),
        });

        let (sender, receiver) = mpsc::channel();
        let disabled = ProgressSink::new(sender, false);
        assert!(!disabled.is_enabled());
        disabled.work(DerivationEvent::BuildStarted {
            drv: "/nix/store/b.drv".to_owned(),
        });
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-044"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-045"))]
    fn thousands_of_valid_derivations_are_never_counted_as_to_build() {
        // A large run in which nearly everything is already in the store.
        let mut reducer = reducer(3_500);
        let drv = |i: usize| format!("/nix/store/{i:05}.drv");
        for i in 0..3_500 {
            derivation(&mut reducer, DerivationEvent::Discovered { drv: drv(i) });
        }
        let known = reducer.snapshot();
        assert_eq!((known.to_confirm, known.to_build), (Some(3_500), Some(0)));
        for i in 4..3_500 {
            derivation(&mut reducer, DerivationEvent::StoreReused { drv: drv(i) });
        }
        let waiting = reducer.snapshot();
        assert_eq!((waiting.to_confirm, waiting.to_build), (Some(4), Some(0)));
        for i in 0..4 {
            derivation(&mut reducer, DerivationEvent::NeedsBuild { drv: drv(i) });
        }
        let confirmed = reducer.snapshot();
        assert_eq!(
            (confirmed.to_confirm, confirmed.to_build, confirmed.cached),
            (Some(0), Some(4), Some(3_496))
        );
        for i in 0..4 {
            derivation(&mut reducer, DerivationEvent::BuildStarted { drv: drv(i) });
            derivation(
                &mut reducer,
                DerivationEvent::BuildSucceeded { drv: drv(i) },
            );
        }
        let done = reducer.snapshot();
        assert_eq!(
            (done.built, done.to_confirm, done.to_build, done.total),
            (Some(4), Some(0), Some(0), Some(3_500))
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-044"))]
    fn a_confirmed_miss_never_downgrades_finished_work() {
        let mut reducer = reducer(1);
        let drv = "/nix/store/a.drv".to_owned();
        derivation(
            &mut reducer,
            DerivationEvent::StoreReused { drv: drv.clone() },
        );
        derivation(&mut reducer, DerivationEvent::NeedsBuild { drv });
        let snapshot = reducer.snapshot();
        assert_eq!((snapshot.cached, snapshot.to_build), (Some(1), Some(0)));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-046"))]
    fn reused_derivations_complete_their_checks_before_any_build_ends() {
        let (sender, receiver) = mpsc::channel();
        let sink = ProgressSink::new(sender, true);
        let drv = |i: usize| format!("/nix/store/{i:05}.drv");
        let reused = 300;
        // The first hundred reuse reports arrive before the check mapping exists.
        for i in 0..100 {
            sink.work(DerivationEvent::StoreReused { drv: drv(i) });
        }
        let checks = (0..=reused)
            .map(|i| (drv(i), vec![format!("check-{i}")]))
            .collect();
        let mapped = sink.clone().with_metadata(checks, BTreeMap::new());
        for i in 100..reused {
            mapped.work(DerivationEvent::StoreReused { drv: drv(i) });
        }
        // One build is blocked and never ends.
        mapped.work(DerivationEvent::BuildStarted { drv: drv(reused) });
        let mut reducer = reducer(reused + 1);
        for event in receiver.try_iter() {
            reducer.apply(event);
        }
        let snapshot = reducer.snapshot();
        assert_eq!(snapshot.checks_complete, reused);
        assert_eq!(snapshot.cached, Some(reused));
        assert_eq!(snapshot.built, Some(0));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-048"))]
    fn load_levels_add_up_across_clients_and_show_only_when_nonzero() {
        let mut reducer = reducer(10);
        let level = |source, running, waiting| ProgressEvent::Activity {
            source,
            running,
            waiting,
        };
        reducer.apply(level(1, 4, 9));
        reducer.apply(level(2, 3, 0));
        let snapshot = reducer.snapshot();
        assert_eq!((snapshot.running, snapshot.waiting), (7, 9));
        let line = format_progress_snapshot(&snapshot, 400);
        assert!(
            line.contains("running 7 \u{b7} waiting for user 9"),
            "{line}"
        );
        reducer.apply(level(1, 0, 0));
        reducer.apply(level(2, 0, 0));
        let line = format_progress_snapshot(&reducer.snapshot(), 400);
        assert!(!line.contains("running"), "{line}");
    }
}
