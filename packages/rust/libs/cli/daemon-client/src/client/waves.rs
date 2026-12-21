use super::{LeaseRequest, Leases};
use std::ops::Range;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// One driver serializes requests and reports completions in finish order.
#[derive(Clone)]
pub struct Waves {
    remaining: Range<usize>,
    active: usize,
    unbuilt: Option<usize>,
    leases: Leases,
}

impl Waves {
    /// A caller can queue one request while another invocation runs.
    pub fn request(&self) -> Option<LeaseRequest> {
        (self.active < 2 && !self.remaining.is_empty())
            .then(|| self.leases.build_request(self.unbuilt))
    }

    pub fn grant(&mut self, slots: Option<u32>) -> Range<usize> {
        let start = self.remaining.start;
        let mut take = self.remaining.len();
        if let Some(k) = slots.filter(|k| *k < self.leases.jobs) {
            // Amortize Nix startup on the first grant. Revisit the share
            // more often as peers finish, without leaving a singleton tail.
            let factor = if start == 0 { 9 } else { 3 };
            let chunk = (k as usize).saturating_mul(factor);
            if take.saturating_sub(chunk) >= 2 {
                take = chunk;
            }
        }
        self.remaining.start += take;
        self.active += 1;
        self.unbuilt = None;
        start..start + take
    }

    pub fn finish(&mut self) {
        self.active -= 1;
    }

    pub fn done(&self) -> bool {
        self.active == 0 && self.remaining.is_empty()
    }
}

impl Waves {
    /// Run the selected chunks and collect results in root order. A worker
    /// publishes a stop decision before releasing its lease so a waiting
    /// acquisition cannot restart a failed batch.
    pub fn execute<T: Send>(
        mut self,
        canceled: impl Fn() -> bool,
        run: impl Fn(Range<usize>, Option<u32>) -> T + Sync,
        stop_on: impl Fn(&T) -> bool + Sync,
    ) -> Vec<(usize, T)> {
        let stop = AtomicBool::new(false);
        let stopped = || stop.load(Ordering::Acquire) || canceled();
        let (send, receive) = mpsc::channel();
        let mut results = Vec::new();
        std::thread::scope(|scope| {
            while !self.done() {
                if !stopped()
                    && let Some(request) = self.request()
                    && let Some(permit) = self.leases.admission.acquire(request, &stopped)
                {
                    if stopped() {
                        continue;
                    }
                    let jobs = permit.admitted().then(|| permit.slots()).flatten();
                    let range = self.grant(jobs);
                    let (run, stop_on, send, stop) = (&run, &stop_on, &send, &stop);
                    scope.spawn(move || {
                        let start = range.start;
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let value = run(range, jobs);
                            if stop_on(&value) {
                                stop.store(true, Ordering::Release);
                            }
                            value
                        }));
                        if result.is_err() {
                            stop.store(true, Ordering::Release);
                        }
                        let _ = send.send((start, result));
                        drop(permit);
                    });
                } else if self.active > 0 {
                    let (start, result) = receive.recv().expect("wave result");
                    results.push((
                        start,
                        result.unwrap_or_else(|error| std::panic::resume_unwind(error)),
                    ));
                    self.finish();
                } else {
                    break;
                }
            }
        });
        results.sort_by_key(|(start, _)| *start);
        results
    }
}

impl Leases {
    /// Start a batch with at most two invocations in flight.
    pub fn run_waves(&self, roots: usize, unbuilt: Option<usize>) -> Waves {
        Waves {
            remaining: 0..roots,
            active: 0,
            unbuilt,
            leases: self.clone(),
        }
    }
}
