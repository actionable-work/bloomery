//! Keep the caller's stderr on its own thread. A scoped worker can block in
//! discovery, formatting or realization without delaying the next heartbeat.
use bloomery_check_support::progress::PlainUpdate;
use std::io::Write;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

pub fn run<T: Send>(
    stderr: &mut impl Write,
    interval: Duration,
    work: impl FnOnce(mpsc::Sender<PlainUpdate>) -> T + Send,
) -> T {
    std::thread::scope(|scope| {
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        let worker = scope.spawn(move || work(tx));
        let mut lines = Lines::new(stderr, interval, || start.elapsed());
        lines.stage("evaluation");
        loop {
            match rx.recv_timeout(lines.remaining()) {
                Ok(update) => {
                    let stage = update.stage;
                    lines.metrics = Some(update);
                    if let Some(stage) = stage {
                        lines.stage(stage);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            lines.tick();
        }
        let result = worker.join().expect("check worker panicked");
        lines.stage("finished");
        result
    })
}

struct Lines<W, C> {
    writer: Option<W>,
    clock: C,
    interval: Duration,
    last: Duration,
    stage: &'static str,
    metrics: Option<PlainUpdate>,
}

impl<W: Write, C: Fn() -> Duration> Lines<W, C> {
    fn new(writer: W, interval: Duration, clock: C) -> Self {
        Self {
            writer: Some(writer),
            clock,
            interval,
            last: Duration::ZERO,
            stage: "",
            metrics: None,
        }
    }

    fn remaining(&self) -> Duration {
        self.interval
            .saturating_sub((self.clock)().saturating_sub(self.last))
    }

    fn tick(&mut self) {
        if self.remaining().is_zero() {
            self.emit();
        }
    }

    fn stage(&mut self, stage: &'static str) {
        if self.stage != stage {
            self.stage = stage;
            self.emit();
        }
    }

    fn emit(&mut self) {
        self.last = (self.clock)();
        let Some(writer) = &mut self.writer else {
            return;
        };
        let seconds = self.last.as_secs();
        let counts = self.metrics.as_ref().map(format_counts).unwrap_or_default();
        let line = format!(
            "progress: {}{counts} · {}m{:02}s elapsed\n",
            self.stage,
            seconds / 60,
            seconds % 60
        );
        if writer
            .write_all(line.as_bytes())
            .and_then(|()| writer.flush())
            .is_err()
        {
            self.writer = None;
        }
    }
}

fn format_counts(update: &PlainUpdate) -> String {
    let snapshot = &update.snapshot;
    let done = snapshot.checks_complete;
    let total = snapshot.checks_total;
    let percent = if done == total {
        100
    } else {
        ((100 * done + total / 2) / total).min(99)
    };
    let count = |n: Option<usize>| n.map_or_else(|| "?".to_owned(), |n| n.to_string());
    let load = |label: &str, n: usize| {
        if n > 0 {
            format!(" · {n} {label}")
        } else {
            String::new()
        }
    };
    format!(
        " · {done}/{total} checks ({percent}%) · {} failed · {} built · {} to confirm · {} to build{}{}",
        update.failed,
        count(snapshot.built),
        count(snapshot.to_confirm),
        count(snapshot.to_build),
        load("running", snapshot.running),
        load("waiting for user", snapshot.waiting)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloomery_check_support::progress::{DerivationEvent, ProgressEvent, ProgressReducer};
    use bloomery_cli_output::TerminalFacts;
    use std::cell::Cell;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-034"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-035"))]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PROGRESS-036"))]
    fn changed_and_idle_snapshots_obey_the_same_deadline() {
        let now = Cell::new(0);
        let interval = TerminalFacts::default()
            .plain_progress_interval(false)
            .unwrap();
        let mut output = Vec::new();
        let mut lines = Lines::new(&mut output, interval, || Duration::from_secs(now.get()));
        lines.stage("evaluation");
        now.set(12);
        lines.stage("build");
        let mut reducer = ProgressReducer::new(3, true);
        reducer.apply(ProgressEvent::Work(DerivationEvent::BuildStarted {
            drv: "a".into(),
        }));
        reducer.apply(ProgressEvent::CheckFinalized {
            id: "b".into(),
            outcome: bloomery_check_support::model::Outcome::Failed,
        });
        lines.metrics = Some(PlainUpdate {
            snapshot: reducer.snapshot(),
            stage: None,
            failed: 1,
        });
        for time in [30, 41, 42, 42, 71, 72, 372, 372] {
            now.set(time);
            lines.tick();
        }
        let text = String::from_utf8(output).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[2].ends_with("0m42s elapsed"));
        assert!(lines[3].ends_with("1m12s elapsed"));
        assert_eq!(
            lines[4],
            "progress: build · 1/3 checks (33%) · 1 failed · 0 built · 0 to confirm · 1 to build · 6m12s elapsed"
        );
    }
}
