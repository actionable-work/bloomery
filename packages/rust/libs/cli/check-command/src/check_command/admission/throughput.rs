//! Processor sharing in simulated milliseconds. Each batch is a forest of
//! chains. A finished node unlocks its successor, which competes with the
//! other ready roots for the same batch's max-jobs slots.
use crate::check_command::catalog::cores_per_job;
use bloomery_daemon::protocol::{ClientMessage, EvalKind, LeaseRequest, PROTOCOL, ServerMessage};
use bloomery_daemon::{
    DaemonConfig,
    broker::{Broker, Inbound},
};
use bloomery_daemon_client::{Admission, Leases, client::Waves};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const CORES: u32 = 8;
const EPS: f64 = 1e-7;

#[derive(Clone)]
struct Chain {
    left: usize,
    remaining: f64,
    duration: f64,
    threads: u32,
    scalable: bool,
}

#[derive(Clone)]
struct Batch {
    eval: Option<EvalKind>,
    ready: VecDeque<Chain>,
    running: Vec<Chain>,
    cutoff: bool,
}

impl Batch {
    fn new(width: usize, depth: usize, duration: u32, threads: u32) -> Self {
        let node = Chain {
            left: depth,
            remaining: duration.into(),
            duration: duration.into(),
            threads,
            scalable: false,
        };
        Self {
            eval: None,
            ready: vec![node; width].into(),
            running: vec![],
            cutoff: false,
        }
    }

    fn eval(kind: EvalKind, ms: u32) -> Self {
        Self {
            eval: Some(kind),
            ..Self::new(1, 1, ms, 1)
        }
    }

    fn advance(&mut self, service: f64, slots: usize) {
        for mut node in std::mem::take(&mut self.running) {
            node.remaining -= service;
            if node.remaining > EPS {
                self.running.push(node);
            } else if node.left > 1 {
                node.left -= 1;
                node.remaining = node.duration;
                self.ready.push_back(node);
            }
        }
        let count = (slots - self.running.len()).min(self.ready.len());
        self.running.extend(self.ready.drain(..count));
    }
}

#[derive(Clone)]
struct Check {
    arrival: f64,
    batches: VecDeque<Batch>,
    queued: Option<f64>,
    waves: Option<Waves>,
    active: Vec<Invocation>,
    serial: u64,
    elapsed: f64,
}

impl Check {
    fn new(arrival: u32, eval: u32, builds: Vec<Batch>) -> Self {
        let mut batches = VecDeque::from([
            Batch::eval(EvalKind::Planner, 20),
            Batch::eval(EvalKind::Catalog, eval),
            Batch::eval(EvalKind::Catalog, eval),
        ]);
        batches.extend(builds);
        Self {
            arrival: arrival.into(),
            batches,
            queued: None,
            waves: None,
            active: vec![],
            serial: 0,
            elapsed: 0.,
        }
    }
}

#[derive(Clone)]
struct Invocation {
    id: u64,
    slots: usize,
    startup: f64,
    batch: Batch,
}

struct Machine {
    cores: u32,
    client: Leases,
    broker: Option<Broker>,
    epoch: Instant,
    now: f64,
    checks: Vec<Check>,
    waits: Vec<f64>,
    planner: f64,
    busy: f64,
}

impl Machine {
    fn grant(&mut self, index: usize, id: u64, slots: u32) {
        let check = &mut self.checks[index];
        let delay = self.now - check.queued.take().unwrap();
        self.waits.push(delay);
        let grant = self.broker.as_ref().map(|_| slots);
        let take = check.waves.as_mut().unwrap().grant(grant).len();
        let pending = &mut check.batches[0];
        let mut batch = Batch {
            ready: pending.ready.drain(..take).collect(),
            running: vec![],
            eval: pending.eval,
            cutoff: pending.cutoff,
        };
        if batch.eval == Some(EvalKind::Planner) {
            self.planner = self.planner.max(delay);
        }
        // Fixed-thread builders ignore NIX_BUILD_CORES. Scalable builders
        // have a quarter serial work and three quarters parallel work.
        // Preserve their seeded native duration at their full thread count.
        if let Some(k) = grant {
            let limit = cores_per_job(self.cores as usize, k, 0) as u32;
            for node in batch.ready.iter_mut().filter(|n| n.scalable) {
                let threads = node.threads.min(limit);
                let relative_time = |n| 0.25 + 0.75 / f64::from(n);
                node.duration *= relative_time(threads) / relative_time(node.threads);
                node.remaining = node.duration;
                node.threads = threads;
            }
        }
        check.active.push(Invocation {
            id,
            slots: slots as usize,
            startup: 150.,
            batch,
        });
    }

    fn send(&mut self, index: usize, message: ClientMessage) {
        let Some(broker) = &mut self.broker else {
            if matches!(message, ClientMessage::Acquire { .. }) {
                self.grant(index, 0, self.cores);
            }
            return;
        };
        let at = self.epoch + Duration::from_secs_f64(self.now / 1000.);
        let peer = index as u64;
        if matches!(message, ClientMessage::Hello { .. }) {
            broker.connect(peer, None, at);
        }
        for (conn, response) in broker.receive(peer, Inbound::Message(message), at).sends {
            match response {
                ServerMessage::Welcome { .. } => {}
                ServerMessage::Admitted {
                    lease_id, slots, ..
                } => self.grant(conn as usize, lease_id, slots.unwrap_or(1)),
                other => panic!("unexpected response {other:?}"),
            }
        }
    }

    fn request_ready(&mut self) -> bool {
        let mut sent = false;
        for index in 0..self.checks.len() {
            let check = &mut self.checks[index];
            if check.arrival > self.now || check.queued.is_some() || check.batches.is_empty() {
                continue;
            }
            let batch = &check.batches[0];
            let waves = check.waves.get_or_insert_with(|| {
                let known = batch
                    .cutoff
                    .then(|| batch.ready.iter().map(|c| c.left).sum());
                self.client.run_waves(batch.ready.len(), known)
            });
            let Some(build) = waves.request() else {
                continue;
            };
            let lease = match batch.eval {
                Some(eval) => LeaseRequest::Eval { eval },
                None => build,
            };
            sent = true;
            check.serial += 1;
            let request_id = check.serial;
            check.queued = Some(self.now);
            if batch.eval == Some(EvalKind::Planner) {
                self.send(
                    index,
                    ClientMessage::Hello {
                        version: PROTOCOL,
                        identity: format!("check-{index}"),
                        priority: None,
                    },
                );
            }
            self.send(
                index,
                ClientMessage::Acquire {
                    request_id,
                    lease,
                    record_key: None,
                    estimated_memory_bytes: None,
                },
            );
        }
        sent
    }

    fn step(&mut self) {
        let mut next = f64::INFINITY;
        let mut demand = 0;
        let mut service = f64::INFINITY;
        for check in &self.checks {
            if check.arrival > self.now {
                next = next.min(check.arrival);
            }
            for inv in &check.active {
                if inv.startup > EPS {
                    next = next.min(self.now + inv.startup);
                }
                for node in &inv.batch.running {
                    demand += node.threads;
                    service = service.min(node.remaining);
                }
            }
        }
        // All runnable threads get an equal fraction of a core.
        let rate = f64::from(self.cores) / f64::from(demand.max(self.cores));
        let dt = (next - self.now).min(service / rate);
        assert!(dt.is_finite(), "deadlock at {}", self.now);
        self.busy += dt * f64::from(demand.min(self.cores));
        self.now += dt;
        let mut releases = vec![];
        for (index, check) in self.checks.iter_mut().enumerate() {
            let Some(waves) = &mut check.waves else {
                continue;
            };
            check.active.retain_mut(|inv| {
                if inv.startup > EPS {
                    inv.startup -= dt;
                    if inv.startup > EPS {
                        return true;
                    }
                    inv.batch.advance(0., inv.slots);
                } else {
                    inv.batch.advance(dt * rate, inv.slots);
                }
                if !inv.batch.running.is_empty() {
                    return true;
                }
                releases.push((index, inv.id));
                waves.finish(self.broker.as_ref().map(|_| inv.slots as u32));
                false
            });
            if waves.done() {
                check.batches.pop_front();
                check.waves = None;
                check.elapsed = self.now - check.arrival;
            }
        }
        for (index, lease_id) in releases {
            self.send(index, ClientMessage::Release { lease_id });
        }
    }
}

fn percentile(values: &[f64], p: usize) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[(p * sorted.len()).div_ceil(100) - 1]
}

fn simulate(checks: Vec<Check>, daemon: bool, cores: u32) -> (f64, f64, f64, String) {
    // Instant is only an opaque origin for the protocol. Never read elapsed time.
    let epoch = Instant::now();
    let config = DaemonConfig {
        max_build_jobs: cores,
        // Leave room for overlapping planner startups under the eval cap.
        max_eval_units: 24,
        max_total: 32,
        ..Default::default()
    };
    let mut model = Machine {
        cores,
        client: Leases::new(Admission::disabled(), Some(cores)),
        broker: daemon.then(|| Broker::with_version_at(&config, PROTOCOL, epoch)),
        epoch,
        now: 0.,
        checks,
        waits: vec![],
        planner: 0.,
        busy: 0.,
    };

    while model.checks.iter().any(|c| !c.batches.is_empty()) {
        while model.request_ready() {}
        model.step();
    }
    let times = model.checks.iter().map(|c| c.elapsed).collect::<Vec<_>>();
    let p95 = percentile(&times, 95);
    let report = format!(
        "span {:.2} checks {times:.2?} p95 {p95:.2} util {:.2}% wait {:.2}/{:.2} planner {:.2}",
        model.now,
        100. * model.busy / model.now / f64::from(cores),
        percentile(&model.waits, 50),
        percentile(&model.waits, 95),
        model.planner
    );
    (model.now, p95, model.planner, report)
}

fn workloads() -> Vec<(&'static str, Vec<Check>)> {
    let mut chain = vec![Check::new(0, 20, vec![Batch::new(1, 2, 500, 1); 12])];
    chain.extend((1..10).map(|i| Check::new(i * 50, 30, vec![Batch::new(3, 1, 110, 2)])));
    let mut seed = 42_u32;
    let mut wide = |count: u32, gap: u32| -> Vec<Check> {
        (0..count)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                Check::new(
                    i * gap,
                    20 + seed % 100,
                    vec![Batch::new(32, 1, 500 + seed % 50, 1)],
                )
            })
            .collect()
    };
    let eight = wide(8, 60);
    let five = wide(5, 360);
    let six = wide(6, 210);
    let mut diverse = |mut checks: Vec<Check>| {
        for check in &mut checks {
            for node in &mut check.batches.back_mut().unwrap().ready {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                node.scalable = true;
                node.threads = 1 + (seed >> 30);
                node.duration = f64::from(100 + seed % 900);
                node.remaining = node.duration;
            }
        }
        checks
    };
    // Put expensive roots first, as the primary lane does.
    let departing = |mut batch: Batch| {
        let mut peer = Batch::new(31, 1, 10_000, 1);
        peer.cutoff = true;
        batch.cutoff = true;
        vec![
            Check::new(0, 20, vec![peer]),
            Check::new(1, 20, vec![batch]),
        ]
    };
    let mut mixed = Batch::new(64, 1, 20_000, 1);
    mixed.ready.extend(Batch::new(448, 1, 10_000, 1).ready);
    vec![
        ("departing-uniform", departing(Batch::new(512, 1, 5000, 1))),
        ("departing-mixed", departing(mixed)),
        ("chain", chain),
        ("wide-8", eight),
        ("wide-5", five.clone()),
        ("wide-6", six.clone()),
        ("mixed", diverse(five)),
        ("burst", diverse(six)),
        (
            "solo",
            vec![Check::new(
                0,
                30,
                vec![
                    Batch::new(12, 3, 200, 2),
                    Batch {
                        cutoff: true,
                        ..Batch::new(1, 4, 50, CORES)
                    },
                ],
            )],
        ),
    ]
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-020"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-021"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-022"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-023"))]
fn concurrent_throughput() {
    let mut report = String::from("Simulated ms, queue waits p50/p95, maximum planner wait");
    let mut passed = true;
    for (name, checks) in workloads() {
        let cores = if name.starts_with("departing") {
            32
        } else {
            CORES
        };
        let (native, p95, _, a) = simulate(checks.clone(), false, cores);
        let (daemon, tail, planner, b) = simulate(checks, true, cores);
        report.push_str(&format!("\n{name} native {a}\n{name} daemon {b}"));
        passed &= daemon <= native * 1.10 && planner == 0.;
        if matches!(name, "mixed" | "burst") {
            passed &= tail <= p95 + EPS;
        }
        if name == "solo" {
            passed &= (daemon - native).abs() <= native * 0.02;
        }
    }
    assert!(passed, "{report}");
}
