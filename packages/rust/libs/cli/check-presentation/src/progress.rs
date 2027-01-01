use bloomery_check_progress::{PlainUpdate, ProgressEvent, ProgressReducer, ProgressSnapshot};
use bloomery_cli_output::TransientLine;
use std::io::Write;
use std::sync::mpsc;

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
                failed: self.reducer.failure_count(),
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
    use super::{ProgressReporter, format_progress_snapshot};
    use bloomery_check_model::Outcome;
    use bloomery_check_progress::{
        DerivationEvent, ProgressEvent, ProgressReducer, ProgressSnapshot as Snapshot,
    };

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
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-030"))]
    fn final_metrics_explain_unfinished_work_after_failure() {
        let mut reporter =
            ProgressReporter::new(ProgressReducer::new(1, true), Vec::new(), true, 200, false);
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
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-048"))]
    fn load_levels_add_up_across_clients_and_show_only_when_nonzero() {
        let mut reducer = ProgressReducer::new(10, true);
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
