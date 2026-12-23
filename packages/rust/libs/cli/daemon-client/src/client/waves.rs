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
    held: u32,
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
        if let Some(k) = slots
            && let LeaseRequest::Build { slots: requested } =
                self.leases.build_request(self.unbuilt)
            // A growing grant that fills the batch's job budget can take
            // the rest. Never pin the remainder to a smaller renewal.
            && (k < self.held || k.saturating_add(self.held) < requested)
        {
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
        self.held += slots.unwrap_or_default();
        self.unbuilt = None;
        start..start + take
    }

    pub fn finish(&mut self, slots: Option<u32>) {
        self.held -= slots.unwrap_or_default();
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
        let (send, receive) = mpsc::channel::<(usize, Option<u32>, std::thread::Result<T>)>();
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
                    // A pending grant may have been made possible by our
                    // own release. Only count slots still in flight.
                    while let Ok((start, completed, result)) = receive.try_recv() {
                        results.push((
                            start,
                            result.unwrap_or_else(|error| std::panic::resume_unwind(error)),
                        ));
                        self.finish(completed);
                    }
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
                        let _ = send.send((start, jobs, result));
                        drop(permit);
                    });
                } else if self.active > 0 {
                    let (start, jobs, result) = receive.recv().expect("wave result");
                    results.push((
                        start,
                        result.unwrap_or_else(|error| std::panic::resume_unwind(error)),
                    ));
                    self.finish(jobs);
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
            held: 0,
            unbuilt,
            leases: self.clone(),
        }
    }

    /// A single missing root can hide a wide dependency graph. Let Nix
    /// coordinate the same roots under a second grant via store locks.
    pub fn build_shared(
        &self,
        unbuilt: Option<usize>,
        canceled: impl Fn() -> bool,
        build: impl Fn(&str, Option<u32>) -> Result<(), String> + Sync,
    ) -> Result<(), String> {
        let (permit, jobs) = self.build(unbuilt, &canceled).ok_or("build canceled")?;
        let LeaseRequest::Build { slots } = self.build_request(unbuilt) else {
            unreachable!()
        };
        let Some(first) = jobs.filter(|k| *k < slots) else {
            return build("built", jobs);
        };
        let finished = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let primary = scope.spawn(|| {
                let result = build("built", jobs);
                finished.store(true, Ordering::Release);
                drop(permit);
                result
            });
            let done = || canceled() || finished.load(Ordering::Acquire) || primary.is_finished();
            let extra = self.build(Some((slots - first) as usize), &done);
            let helper = match extra {
                Some((_permit, Some(k))) if !done() => Some(build("extra", Some(k))),
                _ => None,
            };
            let result = primary
                .join()
                .unwrap_or_else(|e| std::panic::resume_unwind(e));
            result.or_else(|error| helper.unwrap_or(Err(error)))
        })
    }
}
