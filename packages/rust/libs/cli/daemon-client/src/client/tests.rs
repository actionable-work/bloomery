//! Client behavior against real daemons and scripted fakes on temp sockets.

use super::{Admission, Backoff, ClientOptions, Warn};
use crate::discovery;
use crate::protocol::{
    ClientMessage, EvalKind, LeaseKind, LeaseRequest, PROTOCOL, Priority, RejectReason,
    ServerMessage, read_message, write_message,
};
use bloomery_daemon::config::DaemonConfig;
use bloomery_daemon::log::{Decision, Reason, Recording};
use bloomery_daemon::server::{Listener, Shutdown, serve};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const EVAL: LeaseRequest = LeaseRequest::Eval {
    eval: EvalKind::Catalog,
};
const NEVER: &dyn Fn() -> bool = &|| false;

fn socket_path() -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("bc-{pid}-{suffix}.sock"))
}

#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

impl Warnings {
    fn sink(&self) -> Warn {
        let messages = Arc::clone(&self.0);
        Arc::new(move |message: &str| messages.lock().unwrap().push(message.to_owned()))
    }

    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn options(socket: &Path) -> ClientOptions {
    let mut options = ClientOptions::new(socket.to_path_buf(), "/work run".to_owned());
    // Generous, so a loaded machine never turns a slow peer into a loss.
    options.deadline = Duration::from_secs(5);
    options.reconnect_budget = Duration::from_millis(100);
    options.backoff = Backoff {
        initial: Duration::from_millis(2),
        max: Duration::from_millis(10),
    };
    options
}

fn client(socket: &Path, warnings: &Warnings) -> Admission {
    Admission::new(options(socket), warnings.sink())
}

struct Daemon {
    log: Recording,
    shutdown: Shutdown,
    handle: Option<JoinHandle<std::io::Result<()>>>,
}

impl Daemon {
    fn start(path: &Path, max_total: usize) -> Self {
        let config = DaemonConfig {
            heartbeat_interval: Duration::from_millis(20),
            max_total,
            max_build_jobs: 64,
            max_eval_units: 64,
            ..DaemonConfig::default()
        };
        let listener = Listener::bind(path).expect("bind");
        let (log, shutdown) = (Recording::default(), Shutdown::new());
        let handle = {
            let (log, shutdown) = (log.clone(), shutdown.clone());
            std::thread::spawn(move || {
                serve(
                    listener,
                    &config,
                    &shutdown,
                    Box::new(log),
                    Box::new(bloomery_daemon::pressure::NoPressure),
                )
            })
        };
        Self {
            log,
            shutdown,
            handle: Some(handle),
        }
    }

    fn count(&self, decision: Decision, reason: Reason) -> usize {
        let events = self.log.events();
        events
            .iter()
            .filter(|event| event.decision == decision && event.reason == reason)
            .count()
    }

    /// Wait for a decision the daemon logs asynchronously.
    fn await_count(&self, decision: Decision, reason: Reason, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.count(decision, reason) < count {
            assert!(Instant::now() < deadline, "{decision:?} never logged");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn stop(mut self) {
        self.shutdown.request();
        let _ = self.handle.take().expect("running").join();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.shutdown.request();
            let _ = handle.join();
        }
    }
}

/// Accept one connection on `path`, run `script` on it, then go away.
fn fake_daemon(path: &Path, script: impl FnOnce(UnixStream) + Send + 'static) -> JoinHandle<()> {
    let listener = UnixListener::bind(path).expect("bind fake");
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        drop(listener);
        let _ = std::fs::remove_file(&path);
        script(stream);
    })
}

/// A clock for the client's read deadline that moves only when told to.
#[derive(Clone)]
struct FakeClock(Arc<Mutex<Instant>>);

impl Default for FakeClock {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }
}

impl FakeClock {
    fn source(&self) -> super::Clock {
        let now = Arc::clone(&self.0);
        Arc::new(move || *now.lock().unwrap())
    }

    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

/// Wait for a condition the client reaches on its own threads.
fn await_condition(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "condition never held");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Messages the live link has read and requests still awaiting an answer.
fn link_counts(admission: &Admission) -> Option<(u64, usize)> {
    let inner = admission.inner.as_ref().expect("enabled");
    match &*inner.lock() {
        super::State::Ready(link) => Some((
            link.received.load(Ordering::SeqCst),
            link.waiters.lock().unwrap().len(),
        )),
        _ => None,
    }
}
fn welcome(stream: &mut UnixStream, heartbeat_ms: u64) {
    let hello: ClientMessage = read_message(stream).expect("hello");
    assert!(matches!(hello, ClientMessage::Hello { .. }));
    let welcome = ServerMessage::Welcome {
        version: PROTOCOL,
        lease_kinds: vec![LeaseKind::Eval, LeaseKind::Build],
        heartbeat_interval_ms: heartbeat_ms,
    };
    write_message(stream, &welcome).expect("welcome");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-001"))]
fn an_unconfigured_run_opens_no_connection() {
    let warnings = Warnings::default();
    for socket in [None, Some("".into())] {
        let admission = discovery::admission(socket, None, "ws".to_owned(), warnings.sink());
        assert!(!admission.enabled());
        admission.register();
        let permit = admission
            .acquire(LeaseRequest::Build { slots: 3 }, NEVER)
            .expect("local permission");
        assert_eq!((permit.slots(), permit.admitted()), (Some(3), false));
    }
    assert!(warnings.all().is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-005"))]
fn an_unreachable_daemon_at_start_warns_once_and_proceeds() {
    let path = socket_path();
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    admission.register();
    for _ in 0..2 {
        let permit = admission.acquire(EVAL, NEVER).expect("local permission");
        assert!(!permit.admitted());
    }
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].contains(&path.display().to_string()), "{all:?}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-007"))]
fn a_rejected_protocol_version_degrades_with_one_warning() {
    let path = socket_path();
    let fake = fake_daemon(&path, |mut stream| {
        let _: ClientMessage = read_message(&mut stream).expect("hello");
        let reject = ServerMessage::Reject {
            reason: RejectReason::Version,
            message: "protocol major version 1 is not supported".to_owned(),
        };
        write_message(&mut stream, &reject).expect("reject");
    });
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    let permit = admission.acquire(EVAL, NEVER).expect("local permission");
    assert!(!permit.admitted());
    assert!(!admission.acquire(EVAL, NEVER).expect("local").admitted());
    fake.join().expect("fake daemon");
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].contains("rejected"), "{all:?}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-004"))]
fn heartbeats_refresh_the_deadline_and_silence_is_daemon_loss() {
    let path = socket_path();
    let (script, commands) = std::sync::mpsc::channel::<ServerMessage>();
    let fake = fake_daemon(&path, move |mut stream| {
        welcome(&mut stream, 10);
        let _: ClientMessage = read_message(&mut stream).expect("acquire");
        for message in commands {
            write_message(&mut stream, &message).expect("send");
        }
        // Silence past the deadline: the client shuts the connection down.
        assert!(read_message::<ClientMessage>(&mut stream).is_err());
    });
    let clock = FakeClock::default();
    let warnings = Warnings::default();
    let mut options = options(&path);
    options.deadline = Duration::from_millis(300);
    options.clock = clock.source();
    let admission = Admission::new(options, warnings.sink());
    let acquirer = {
        let admission = admission.clone();
        std::thread::spawn(move || admission.acquire(EVAL, NEVER).expect("permit"))
    };
    // Each heartbeat lands before the clock moves on by most of a deadline,
    // so the wait outlasts several deadlines in all.
    for count in 1..=4 {
        script.send(ServerMessage::Heartbeat).expect("heartbeat");
        await_condition(|| link_counts(&admission) == Some((count, 1)));
        clock.advance(Duration::from_millis(200));
    }
    let admitted = ServerMessage::Admitted {
        request_id: 1,
        lease_id: 7,
        slots: None,
    };
    script.send(admitted).expect("admitted");
    let permit = acquirer.join().expect("acquirer");
    assert!(permit.admitted());
    drop(script);
    clock.advance(Duration::from_millis(300));
    fake.join()
        .expect("the client closed the silent connection");
    let fallback = admission.acquire(EVAL, NEVER).expect("local permission");
    assert!(!fallback.admitted());
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].contains("lost the admission daemon"), "{all:?}");
    drop(permit);
    admission.close();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-006"))]
fn a_lost_daemon_is_reconnected_and_coordination_resumes() {
    let path = socket_path();
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    let first = Daemon::start(&path, 4);
    assert!(admission.acquire(EVAL, NEVER).expect("admitted").admitted());
    first.stop();
    // The daemon restarts before the next acquisition: coordination resumes.
    let second = Daemon::start(&path, 4);
    assert!(admission.acquire(EVAL, NEVER).expect("admitted").admitted());
    second.await_count(Decision::Admitted, Reason::Capacity, 1);
    second.stop();
    // While the daemon stays away, acquisitions proceed under local limits.
    assert!(!admission.acquire(EVAL, NEVER).expect("local").admitted());
    assert!(!admission.acquire(EVAL, NEVER).expect("local").admitted());
    let third = Daemon::start(&path, 4);
    let resumed = (0..1000).any(|_| {
        let admitted = admission.acquire(EVAL, NEVER).expect("permit").admitted();
        if !admitted {
            std::thread::sleep(Duration::from_millis(2));
        }
        admitted
    });
    assert!(resumed, "the client reconnects to the restarted daemon");
    third.await_count(Decision::Admitted, Reason::Capacity, 1);
    let all = warnings.all();
    assert_eq!(all.len(), 2, "one warning per loss: {all:?}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-008"))]
fn leases_are_released_on_success_failure_cancellation_and_close() {
    let path = socket_path();
    let daemon = Daemon::start(&path, 1);
    let warnings = Warnings::default();
    let holder = client(&path, &warnings);
    let other = client(&path, &warnings);

    // Success: the permit's scope ends.
    drop(holder.acquire(EVAL, NEVER).expect("admitted"));
    // Failure: the work panics while holding the permit.
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _permit = holder.acquire(EVAL, NEVER).expect("admitted");
        panic!("work failed");
    }));
    assert!(failed.is_err());
    daemon.await_count(Decision::Released, Reason::ClientRelease, 2);

    // Cancellation: a queued acquisition gives up, and a late admission is
    // released by the client.
    let held = holder.acquire(EVAL, NEVER).expect("admitted");
    let canceled = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (other, canceled) = (other.clone(), Arc::clone(&canceled));
        std::thread::spawn(move || {
            other
                .acquire(EVAL, &|| canceled.load(Ordering::SeqCst))
                .is_none()
        })
    };
    daemon.await_count(Decision::Queued, Reason::CapacityExhausted, 1);
    canceled.store(true, Ordering::SeqCst);
    assert!(
        waiter.join().expect("waiter"),
        "the canceled acquisition gives up"
    );
    drop(held);
    daemon.await_count(Decision::Released, Reason::ClientRelease, 4);

    // Close: a lease still held is released before the connection closes.
    let kept = holder.acquire(EVAL, NEVER).expect("admitted");
    assert!(kept.admitted());
    holder.close();
    daemon.await_count(Decision::Released, Reason::ClientRelease, 5);
    assert_eq!(daemon.count(Decision::Reclaimed, Reason::Disconnected), 0);
    drop(kept);
    assert!(other.acquire(EVAL, NEVER).expect("admitted").admitted());
    assert!(warnings.all().is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-009"))]
fn the_priority_class_comes_from_the_environment() {
    let warnings = Warnings::default();
    let sink = warnings.sink();
    assert_eq!(discovery::priority(None, &sink), Priority::Normal);
    assert_eq!(discovery::priority(Some("normal"), &sink), Priority::Normal);
    assert_eq!(
        discovery::priority(Some("interactive"), &sink),
        Priority::Interactive
    );
    assert!(warnings.all().is_empty());
    assert_eq!(discovery::priority(Some("urgent"), &sink), Priority::Normal);
    let all = warnings.all();
    assert_eq!(all.len(), 1);
    assert!(
        all[0].contains("BLOOMERY_DAEMON_PRIORITY=urgent"),
        "{all:?}"
    );

    let path = socket_path();
    let daemon = Daemon::start(&path, 1);
    let admission = discovery::admission(
        Some(path.clone().into()),
        Some("interactive".into()),
        "ws".to_owned(),
        warnings.sink(),
    );
    assert!(admission.acquire(EVAL, NEVER).expect("admitted").admitted());
    daemon.await_count(Decision::Admitted, Reason::Capacity, 1);
    let events = daemon.log.events();
    let admitted = events
        .iter()
        .find(|event| event.decision == Decision::Admitted)
        .expect("admission");
    assert_eq!(admitted.priority, Some(Priority::Interactive));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-008"))]
fn an_admission_delivered_as_the_caller_gives_up_is_released() {
    let path = socket_path();
    let (admit, admit_now) = std::sync::mpsc::channel::<()>();
    let fake = fake_daemon(&path, move |mut stream| {
        welcome(&mut stream, 1000);
        let ClientMessage::Acquire { request_id, .. } = read_message(&mut stream).expect("acquire")
        else {
            panic!("expected acquire");
        };
        admit_now.recv().expect("admit");
        let admitted = ServerMessage::Admitted {
            request_id,
            lease_id: 7,
            slots: None,
        };
        write_message(&mut stream, &admitted).expect("admitted");
        let release: ClientMessage = read_message(&mut stream).expect("release");
        assert_eq!(release, ClientMessage::Release { lease_id: 7 });
    });
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    let probe = admission.clone();
    let calls = AtomicUsize::new(0);
    let admit = Mutex::new(admit);
    // The caller gives up just after the admission reached its channel.
    let canceled = || {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return false;
        }
        let _ = admit.lock().unwrap().send(());
        await_condition(|| link_counts(&probe).is_some_and(|(_, waiting)| waiting == 0));
        true
    };
    assert!(admission.acquire(EVAL, &canceled).is_none());
    fake.join().expect("the late admission was released");
    assert!(warnings.all().is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-012"))]
fn a_daemon_that_never_answers_delays_the_run_only_by_the_handshake() {
    let path = socket_path();
    // Bound but never accepting: the connection waits in the backlog.
    let listener = UnixListener::bind(&path).expect("bind");
    let warnings = Warnings::default();
    let mut options = options(&path);
    options.handshake = Duration::from_millis(50);
    let admission = Admission::new(options, warnings.sink());
    let permit = admission.acquire(EVAL, NEVER).expect("local permission");
    assert!(!permit.admitted());
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].contains("unreachable"), "{all:?}");
    drop(listener);
    let _ = std::fs::remove_file(&path);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-013"))]
fn any_rejection_degrades_with_its_reason() {
    let path = socket_path();
    let fake = fake_daemon(&path, |mut stream| {
        let _: ClientMessage = read_message(&mut stream).expect("hello");
        let reject = ServerMessage::Reject {
            reason: RejectReason::IdentityTooLong,
            message: "the identity exceeds 256 bytes".to_owned(),
        };
        write_message(&mut stream, &reject).expect("reject");
    });
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    assert!(!admission.acquire(EVAL, NEVER).expect("local").admitted());
    fake.join().expect("fake daemon");
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(
        all[0].contains("rejected this client (the identity exceeds 256 bytes)"),
        "{all:?}"
    );
    assert!(!all[0].contains("unreachable"), "{all:?}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-015"))]
fn cancellation_interrupts_a_busy_retry() {
    let path = socket_path();
    let fake = {
        fake_daemon(&path, move |mut stream| {
            welcome(&mut stream, 1000);
            let ClientMessage::Acquire { request_id, .. } =
                read_message(&mut stream).expect("acquire")
            else {
                panic!("expected acquire");
            };
            let busy = ServerMessage::Busy {
                request_id,
                reason: crate::protocol::BusyReason::QueueFull,
            };
            write_message(&mut stream, &busy).expect("busy");
            // The client closes without retrying.
            assert!(read_message::<ClientMessage>(&mut stream).is_err());
        })
    };
    let warnings = Warnings::default();
    let mut options = options(&path);
    // A retry this far off would outlast the test's time limit.
    options.backoff = Backoff {
        initial: Duration::from_secs(600),
        max: Duration::from_secs(600),
    };
    let admission = Admission::new(options, warnings.sink());
    // The reader hands the Busy over as it drops the waiter, so once the link
    // has read one message and awaits none, the answer is delivered. The
    // answer wait may still check once after that; any later check is the
    // Busy pause.
    let checked = AtomicBool::new(false);
    let canceled =
        || link_counts(&admission) == Some((1, 0)) && checked.swap(true, Ordering::SeqCst);
    assert!(admission.acquire(EVAL, &canceled).is_none());
    admission.close();
    fake.join().expect("fake daemon");
    assert!(warnings.all().is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-016"))]
fn a_failed_write_closes_the_connection_while_the_daemon_keeps_sending() {
    let path = socket_path();
    let (stopped_reading, reading_stopped) = std::sync::mpsc::channel();
    let (closed, connection_closed) = std::sync::mpsc::channel();
    let fake = fake_daemon(&path, move |mut stream| {
        welcome(&mut stream, 1000);
        let ClientMessage::Acquire { request_id, .. } = read_message(&mut stream).expect("acquire")
        else {
            panic!("expected acquire");
        };
        let admitted = ServerMessage::Admitted {
            request_id,
            lease_id: 7,
            slots: None,
        };
        write_message(&mut stream, &admitted).expect("admitted");
        // The client's next write fails, while this side keeps sending.
        stream
            .shutdown(std::net::Shutdown::Read)
            .expect("stop reading");
        stopped_reading.send(()).expect("signal");
        let error = loop {
            if let Err(error) = write_message(&mut stream, &ServerMessage::Heartbeat) {
                break error;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        closed.send(error.kind()).expect("report");
    });
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    let held = admission.acquire(EVAL, NEVER).expect("admitted");
    assert!(held.admitted());
    reading_stopped.recv().expect("fake stopped reading");
    // The acquire cannot be written: the link is lost and, with the daemon
    // gone for good, the acquisition proceeds locally.
    let fallback = admission.acquire(EVAL, NEVER).expect("local permission");
    assert!(!fallback.admitted());
    // The client shut the connection down, so the old reader stopped and the
    // daemon sees the connection end and reclaims lease 7.
    let kind = connection_closed
        .recv_timeout(Duration::from_secs(10))
        .expect("the client closed the connection");
    assert_eq!(kind, std::io::ErrorKind::BrokenPipe);
    fake.join().expect("fake daemon");
    assert_eq!(link_counts(&admission), None);
    // The lease belonged to the closed connection: dropping it writes nothing.
    drop(held);
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].contains("lost the admission daemon"), "{all:?}");
    admission.close();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-017"))]
fn a_stuck_connection_blocks_no_other_acquirer_of_the_run() {
    let path = socket_path();
    // The daemon accepts the connection, reads the hello, and never answers;
    // only closing the connection, when the test says so, ends the attempt.
    let (stuck_reported, connection_stuck) = std::sync::mpsc::channel::<()>();
    let (release, hold_open) = std::sync::mpsc::channel::<()>();
    let fake = fake_daemon(&path, move |mut stream| {
        let _: ClientMessage = read_message(&mut stream).expect("hello");
        stuck_reported
            .send(())
            .expect("report the stuck connection");
        let _ = hold_open.recv();
    });
    let warnings = Warnings::default();
    let mut options = options(&path);
    // Far beyond the test, so the attempt stays stuck until the daemon closes.
    options.handshake = Duration::from_secs(600);
    let admission = Admission::new(options, warnings.sink());
    // Each acquirer counts its passes through the acquisition loop.
    let acquirer = |lease: LeaseRequest| {
        let admission = admission.clone();
        let passes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&passes);
        let worker = std::thread::spawn(move || {
            let canceled = move || {
                counted.fetch_add(1, Ordering::SeqCst);
                false
            };
            let permit = admission
                .acquire(lease, &canceled)
                .expect("local permission");
            (permit.admitted(), permit.slots())
        });
        (worker, passes)
    };

    // The first acquirer opens the connection that stays stuck on its hello.
    let (first, _) = acquirer(EVAL);
    connection_stuck
        .recv_timeout(Duration::from_secs(10))
        .expect("the daemon never read the hello");
    let inner = admission.inner.as_ref().expect("enabled");
    {
        let state = inner
            .state
            .try_lock()
            .expect("the state lock was held across the stuck connection");
        assert!(matches!(*state, super::State::Connecting));
    }
    // A run-start registration needs the same lock and returns at once.
    admission.register();

    // Two other acquirers of the run keep polling while the attempt is stuck:
    // they wait for it, and no lock blocks them.
    let others = [
        (acquirer(EVAL), (false, None)),
        (acquirer(LeaseRequest::Build { slots: 3 }), (false, Some(3))),
    ];
    for ((_, passes), _) in &others {
        await_condition(|| passes.load(Ordering::SeqCst) >= 3);
    }
    assert!(!first.is_finished(), "the stuck attempt ended early");
    for ((worker, _), _) in &others {
        assert!(!worker.is_finished(), "an acquirer skipped the attempt");
    }

    // Once the attempt fails, every acquirer proceeds under local limits.
    release.send(()).expect("release the stuck connection");
    fake.join().expect("fake daemon");
    assert_eq!(first.join().expect("stuck acquirer"), (false, None));
    for ((worker, _), expected) in others {
        assert_eq!(worker.join().expect("acquirer"), expected);
    }
    admission.close();
    let all = warnings.all();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].contains(&path.display().to_string()), "{all:?}");
    assert!(all[0].contains("unreachable"), "{all:?}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-011"))]
fn concurrent_acquirers_share_one_connection_with_distinct_request_ids() {
    let path = socket_path();
    let daemon = Daemon::start(&path, 3);
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    let lanes = [
        LeaseRequest::Build { slots: 2 },
        LeaseRequest::Build { slots: 1 },
        LeaseRequest::Eval {
            eval: EvalKind::Cutoff,
        },
        LeaseRequest::Eval {
            eval: EvalKind::Planner,
        },
    ];
    // Four acquirers race on one handle; the fourth waits for a release.
    let barrier = Arc::new(std::sync::Barrier::new(lanes.len()));
    let workers = lanes.map(|lease| {
        let (admission, barrier) = (admission.clone(), Arc::clone(&barrier));
        let log = daemon.log.clone();
        std::thread::spawn(move || {
            barrier.wait();
            let permit = admission.acquire(lease, NEVER).expect("admitted");
            assert!(permit.admitted());
            // Hold the lease until the fourth request queues behind the cap.
            await_condition(|| {
                log.events()
                    .iter()
                    .any(|event| event.decision == Decision::Queued)
            });
            (lease, permit.slots())
        })
    });
    for worker in workers {
        let (lease, slots) = worker.join().expect("worker");
        let expected = match lease {
            LeaseRequest::Build { slots } => Some(slots),
            LeaseRequest::Eval { .. } => None,
        };
        // Every answer reached the acquirer that asked for it.
        assert_eq!(slots, expected);
    }
    daemon.await_count(Decision::Released, Reason::ClientRelease, lanes.len());
    let events = daemon.log.events();
    let admitted = events
        .iter()
        .filter(|event| event.decision == Decision::Admitted)
        .collect::<Vec<_>>();
    assert_eq!(admitted.len(), lanes.len());
    let connections = admitted
        .iter()
        .map(|event| event.connection)
        .collect::<std::collections::BTreeSet<_>>();
    let requests = admitted
        .iter()
        .map(|event| event.request_id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(connections.len(), 1, "one connection per run");
    assert_eq!(requests.len(), lanes.len(), "distinct request ids");
    assert!(warnings.all().is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-022"))]
fn confirmation_requests_one_slot_and_batches_count_distinct_derivations() {
    let leases = super::Leases::new(Admission::disabled(), Some(3));
    let paths = ["a", "a", "b", "c", "d"].map(String::from);
    assert_eq!(leases.hold(&paths[..1]).0.slots(), Some(1));
    assert_eq!(leases.hold(&paths[..3]).0.slots(), Some(2));
    assert_eq!(leases.hold(&paths).0.slots(), Some(3));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-TIMING-009"))]
fn every_acquisition_is_recorded_under_its_lease_kind() {
    let leases = crate::Leases::default();
    assert!(leases.wait_ms().is_empty());
    let _planner = leases.eval(crate::protocol::EvalKind::Planner, NEVER);
    let _catalog = leases.eval(crate::protocol::EvalKind::Catalog, NEVER);
    let _again = leases.eval(crate::protocol::EvalKind::Catalog, NEVER);
    let _build = leases.build(Some(3), NEVER);
    leases.note_wait("lookup", std::time::Duration::from_millis(7));
    leases.note_wait("lookup", std::time::Duration::from_millis(5));
    let waits = leases.wait_ms();
    assert_eq!(
        waits.keys().map(String::as_str).collect::<Vec<_>>(),
        ["lease:build", "lease:catalog", "lease:planner", "lookup"]
    );
    assert_eq!(waits["lookup"], 12);
}

#[cfg(target_os = "linux")]
#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-027"))]
fn concurrent_record_misses_evaluate_once_even_with_spare_capacity() {
    let path = socket_path();
    let daemon = Daemon::start(&path, 8);
    let warnings = Warnings::default();
    let leader = super::Leases::new(client(&path, &warnings), None);
    let follower = super::Leases::new(client(&path, &warnings), None);
    let published = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let waiter = leader
            .with_record(
                EvalKind::Catalog,
                NEVER,
                || None,
                || Some(42),
                || {
                    let waiter = scope.spawn(|| {
                        follower.with_record(
                            EvalKind::Catalog,
                            NEVER,
                            || published.load(Ordering::Acquire).then_some(17),
                            || Some(42),
                            || panic!("duplicate evaluation"),
                        )
                    });
                    daemon.await_count(Decision::Queued, Reason::CapacityExhausted, 1);
                    published.store(true, Ordering::Release);
                    waiter
                },
            )
            .unwrap();
        assert_eq!(waiter.join().unwrap(), Some(17));
    });
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-011"))]
fn older_daemons_receive_plain_eval_requests() {
    let path = socket_path();
    let server = fake_daemon(&path, |mut stream| {
        let _: ClientMessage = read_message(&mut stream).unwrap();
        write_message(
            &mut stream,
            &ServerMessage::Welcome {
                version: crate::protocol::Version { major: 1, minor: 1 },
                lease_kinds: vec![LeaseKind::Eval],
                heartbeat_interval_ms: 1000,
            },
        )
        .unwrap();
        let request: ClientMessage = read_message(&mut stream).unwrap();
        let ClientMessage::Acquire {
            request_id,
            record_key: None,
            ..
        } = request
        else {
            panic!("unexpected request {request:?}")
        };
        write_message(
            &mut stream,
            &ServerMessage::Admitted {
                request_id,
                lease_id: 1,
                slots: None,
            },
        )
        .unwrap();
        let _: ClientMessage = read_message(&mut stream).unwrap();
    });
    let leases = super::Leases::new(client(&path, &Warnings::default()), None);
    assert_eq!(
        leases.with_record(EvalKind::Planner, NEVER, || None, || Some(42), || 17),
        Some(17)
    );
    server.join().unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-028"))]
fn only_a_registered_client_offers_its_user_runtime_for_fact_sharing() {
    let path = socket_path();
    let _daemon = Daemon::start(&path, 4);
    let warnings = Warnings::default();
    let admission = client(&path, &warnings);
    let directory = || Some("/private/runtime".into());
    assert!(Admission::disabled().runtime_for(directory()).is_none());
    assert!(admission.runtime_for(directory()).is_none());
    admission.register();
    assert!(admission.runtime_for(None).is_none());
    assert_eq!(
        admission.runtime_for(directory()).unwrap().0,
        Path::new("/private/runtime")
    );
    admission.close();
    assert!(admission.runtime_for(directory()).is_none());
}
