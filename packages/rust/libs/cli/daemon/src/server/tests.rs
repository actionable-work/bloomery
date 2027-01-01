//! Integration tests over a real Unix socket in the temporary directory.

use super::{BindError, Listener, Shutdown, serve};
use crate::config::DaemonConfig;
use crate::log::{Decision, DecisionEvent, Reason, Recording};
use crate::pressure::{PressureSource, Reading, Sample};
use crate::protocol::{
    BusyReason, ClientMessage, EvalKind, FRAME_LIMIT, GoodbyeReason, LeaseRequest, PROTOCOL,
    RejectReason, ServerMessage, Version, encode, read_message, write_message,
};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

const READ_DEADLINE: Duration = Duration::from_secs(10);
const EVAL: LeaseRequest = LeaseRequest::Eval {
    eval: EvalKind::Planner,
};

fn socket_path() -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("bd-{}-{suffix}.sock", std::process::id()))
}

fn config(max_total: usize, max_queued: usize) -> DaemonConfig {
    DaemonConfig {
        heartbeat_interval: Duration::from_millis(40),
        max_total,
        max_queued,
        max_build_jobs: 64,
        max_eval_units: 64,
        ..DaemonConfig::default()
    }
}

struct Daemon {
    path: PathBuf,
    shutdown: Shutdown,
    log: Recording,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl Daemon {
    fn start(config: DaemonConfig) -> Self {
        Self::start_at(socket_path(), config)
    }

    fn start_at(path: PathBuf, config: DaemonConfig) -> Self {
        Self::start_sampling(path, config, Box::new(crate::pressure::NoPressure))
    }

    fn start_sampling(
        path: PathBuf,
        config: DaemonConfig,
        pressure: Box<dyn PressureSource>,
    ) -> Self {
        let listener = Listener::bind(&path).expect("bind");
        Self::serving(listener, path, config, pressure)
    }

    fn serving(
        listener: Listener,
        path: PathBuf,
        config: DaemonConfig,
        pressure: Box<dyn PressureSource>,
    ) -> Self {
        let shutdown = Shutdown::new();
        let log = Recording::default();
        let handle = {
            let (shutdown, log) = (shutdown.clone(), log.clone());
            std::thread::spawn(move || serve(listener, &config, &shutdown, Box::new(log), pressure))
        };
        Self {
            path,
            shutdown,
            log,
            handle: Some(handle),
        }
    }

    fn client(&self, identity: &str) -> Client {
        let mut client = Client::connect(&self.path);
        assert!(matches!(
            client.hello(PROTOCOL, identity),
            ServerMessage::Welcome { .. }
        ));
        client
    }

    /// Wait until the daemon has queued `count` requests in total.
    fn await_queued(&self, count: usize) {
        let deadline = std::time::Instant::now() + READ_DEADLINE;
        while self.queued() < count {
            assert!(
                std::time::Instant::now() < deadline,
                "requests never queued"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The decision log once `ready` holds. The daemon records decisions after
    /// it sends their answers, so a test that saw an answer waits for its log.
    fn events_once(&self, ready: impl Fn(&[DecisionEvent]) -> bool) -> Vec<DecisionEvent> {
        let deadline = std::time::Instant::now() + READ_DEADLINE;
        loop {
            let events = self.log.events();
            if ready(&events) {
                return events;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "decisions never logged: {events:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn queued(&self) -> usize {
        let events = self.log.events();
        events
            .iter()
            .filter(|event| event.decision == Decision::Queued)
            .count()
    }

    fn stop(mut self) -> io::Result<()> {
        self.shutdown.request();
        self.handle
            .take()
            .expect("running")
            .join()
            .expect("serve thread")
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

struct Client {
    stream: UnixStream,
}

impl Client {
    fn connect(path: &Path) -> Self {
        let stream = UnixStream::connect(path).expect("connect");
        stream
            .set_read_timeout(Some(READ_DEADLINE))
            .expect("deadline");
        Self { stream }
    }

    fn send(&mut self, message: &ClientMessage) {
        write_message(&mut self.stream, message).expect("send");
    }

    fn hello(&mut self, version: Version, identity: &str) -> ServerMessage {
        self.send(&ClientMessage::Hello {
            version,
            identity: identity.to_owned(),
            priority: None,
        });
        self.receive()
    }

    fn acquire(&mut self, request_id: u64, lease: LeaseRequest) {
        self.send(&ClientMessage::Acquire {
            request_id,
            lease,
            record_key: None,
            estimated_memory_bytes: None,
        });
    }

    fn release(&mut self, lease_id: u64) {
        self.send(&ClientMessage::Release { lease_id });
    }

    fn receive(&mut self) -> ServerMessage {
        read_message(&mut self.stream).expect("server message")
    }

    /// The next message other than a heartbeat, and how many heartbeats preceded it.
    fn answer(&mut self) -> (ServerMessage, usize) {
        let mut beats = 0;
        loop {
            match self.receive() {
                ServerMessage::Heartbeat => beats += 1,
                message => return (message, beats),
            }
        }
    }

    fn admitted(&mut self) -> (u64, u64) {
        match self.answer().0 {
            ServerMessage::Admitted {
                request_id,
                lease_id,
                ..
            } => (request_id, lease_id),
            other => panic!("expected admission, got {other:?}"),
        }
    }

    fn expect_closed(&mut self) {
        let mut byte = [0_u8; 1];
        loop {
            match self.stream.read(&mut byte) {
                Ok(0) => return,
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return,
                Ok(_) => continue,
                Err(error) => panic!("expected the daemon to close the stream: {error}"),
            }
        }
    }
}

fn rejection(message: ServerMessage) -> RejectReason {
    match message {
        ServerMessage::Reject { reason, .. } => reason,
        other => panic!("expected a rejection, got {other:?}"),
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-001"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-006"))]
fn handshake_negotiates_minors_and_rejects_other_majors() {
    let daemon = Daemon::start(config(1, 1));
    let mut newer = Client::connect(&daemon.path);
    let welcome = newer.hello(Version { major: 1, minor: 9 }, "newer");
    assert!(matches!(
        welcome,
        ServerMessage::Welcome { version, heartbeat_interval_ms: 40, .. } if version == PROTOCOL
    ));
    let mut foreign = Client::connect(&daemon.path);
    let ServerMessage::Reject { reason, message } =
        foreign.hello(Version { major: 2, minor: 0 }, "foreign")
    else {
        panic!("expected a rejection");
    };
    assert_eq!(reason, RejectReason::Version);
    assert!(message.contains("major version 2") && message.contains("major version 1"));
    foreign.expect_closed();
    newer.acquire(1, EVAL);
    assert_eq!(newer.admitted(), (1, 1));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-002"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-004"))]
fn decisions_carry_the_identity_and_the_socket_peer_uid() {
    let daemon = Daemon::start(config(1, 1));
    let mut client = daemon.client("/work/a run-7");
    client.acquire(3, LeaseRequest::Build { slots: 2 });
    let ServerMessage::Admitted { slots, .. } = client.answer().0 else {
        panic!("expected admission");
    };
    assert_eq!(slots, Some(2));
    let events = daemon.events_once(|events| {
        events
            .iter()
            .any(|event| event.decision == Decision::Admitted)
    });
    let event = events
        .iter()
        .find(|event| event.decision == Decision::Admitted)
        .expect("admission event");
    assert_eq!(event.identity.as_deref(), Some("/work/a run-7"));
    assert_eq!(event.request_id, Some(3));
    if cfg!(target_os = "linux") {
        assert_eq!(event.peer_uid, Some(crate::current_uid()));
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-003"))]
fn answers_on_one_connection_match_their_request_ids() {
    let daemon = Daemon::start(config(1, 1));
    let mut client = daemon.client("ws");
    client.acquire(7, LeaseRequest::Build { slots: 3 });
    client.acquire(9, EVAL);
    client.acquire(11, EVAL);
    let first = client.answer().0;
    assert_eq!(
        first,
        ServerMessage::Admitted {
            request_id: 7,
            lease_id: 1,
            slots: Some(3),
        }
    );
    assert_eq!(
        client.answer().0,
        ServerMessage::Busy {
            request_id: 11,
            reason: BusyReason::QueueFull,
        }
    );
    client.release(1);
    assert_eq!(client.admitted(), (9, 2));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-004"))]
fn a_release_admits_another_connection_at_once() {
    let daemon = Daemon::start(config(1, 4));
    let mut holder = daemon.client("holder");
    let mut waiter = daemon.client("waiter");
    holder.acquire(1, EVAL);
    let (_, lease) = holder.admitted();
    // The reply precedes logging. Establish the log order across the two
    // reader threads before testing the release and its immediate regrant.
    daemon.events_once(|events| {
        events
            .iter()
            .any(|event| event.decision == Decision::Admitted)
    });
    waiter.acquire(1, EVAL);
    daemon.await_queued(1);
    holder.release(lease);
    assert_eq!(waiter.admitted(), (1, 2));
    let events = daemon.events_once(|events| events.len() >= 4);
    let decisions: Vec<Decision> = events.iter().map(|event| event.decision).collect();
    assert_eq!(
        decisions,
        [
            Decision::Admitted,
            Decision::Queued,
            Decision::Released,
            Decision::Admitted,
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-005"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-003"))]
fn a_dropped_connection_frees_its_leases_and_queue_position() {
    let daemon = Daemon::start(config(1, 4));
    let mut holder = daemon.client("holder");
    let mut waiter = daemon.client("waiter");
    holder.acquire(1, EVAL);
    holder.admitted();
    holder.acquire(2, EVAL);
    waiter.acquire(5, EVAL);
    // Abrupt disconnect: no release, a request still queued ahead of the waiter.
    drop(holder);
    assert_eq!(waiter.admitted(), (5, 2));
    let events = daemon.events_once(|events| {
        events
            .iter()
            .any(|event| event.decision == Decision::Discarded)
    });
    let reasons: Vec<(Decision, Reason)> = events
        .iter()
        .map(|event| (event.decision, event.reason))
        .filter(|(decision, _)| matches!(decision, Decision::Reclaimed | Decision::Discarded))
        .collect();
    assert_eq!(
        reasons,
        [
            (Decision::Reclaimed, Reason::Disconnected),
            (Decision::Discarded, Reason::Disconnected),
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-007"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-003"))]
fn malformed_and_oversized_frames_close_only_their_connection() {
    let daemon = Daemon::start(config(2, 4));
    let mut bystander = daemon.client("bystander");
    bystander.acquire(1, EVAL);
    let (_, lease) = bystander.admitted();

    let mut garbled = daemon.client("garbled");
    garbled.acquire(1, EVAL);
    garbled.admitted();
    let body = b"{not json";
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(body);
    garbled.stream.write_all(&frame).expect("garbled frame");
    assert_eq!(rejection(garbled.answer().0), RejectReason::Malformed);
    garbled.expect_closed();

    let mut oversized = daemon.client("oversized");
    let length = (FRAME_LIMIT as u32 + 1).to_be_bytes();
    oversized
        .stream
        .write_all(&length)
        .expect("oversized prefix");
    assert_eq!(rejection(oversized.answer().0), RejectReason::FrameTooLarge);
    oversized.expect_closed();

    // The garbled client's lease was reclaimed; the bystander is unaffected.
    bystander.release(lease);
    bystander.acquire(2, EVAL);
    bystander.acquire(3, EVAL);
    assert_eq!(bystander.admitted().0, 2);
    assert_eq!(bystander.admitted().0, 3);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-009"))]
fn a_queued_request_is_kept_alive_by_heartbeats() {
    let daemon = Daemon::start(config(1, 4));
    let mut holder = daemon.client("holder");
    let mut waiter = daemon.client("waiter");
    holder.acquire(1, EVAL);
    let (_, lease) = holder.admitted();
    waiter.acquire(1, EVAL);
    daemon.await_queued(1);
    for _ in 0..3 {
        assert_eq!(waiter.receive(), ServerMessage::Heartbeat);
    }
    holder.release(lease);
    assert_eq!(waiter.admitted(), (1, 2));
}

/// Flood acquires without reading answers until the daemon drops the stream.
fn flood_until_disconnected(client: &mut Client) -> bool {
    for request_id in 1..200_000 {
        let frame = encode(&ClientMessage::Acquire {
            request_id,
            lease: EVAL,
            record_key: None,
            estimated_memory_bytes: None,
        });
        if client.stream.write_all(&frame).is_err() {
            return true;
        }
    }
    false
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-010"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-003"))]
fn a_client_that_stops_reading_is_disconnected_and_reclaimed() {
    let config = DaemonConfig {
        outbound_buffer_bytes: 1024,
        ..config(1, 1)
    };
    let daemon = Daemon::start(config);
    let mut stalled = daemon.client("stalled");
    assert!(flood_until_disconnected(&mut stalled));
    let mut other = daemon.client("other");
    other.acquire(1, EVAL);
    assert_eq!(other.admitted().0, 1);
    daemon.events_once(|events| {
        events.iter().any(|event| {
            event.decision == Decision::Reclaimed && event.reason == Reason::OutboundOverflow
        })
    });
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-006"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-007"))]
fn shutdown_notifies_clients_removes_the_socket_and_a_restart_starts_empty() {
    let path = socket_path();
    let daemon = Daemon::start_at(path.clone(), config(1, 4));
    let mut holder = daemon.client("holder");
    holder.acquire(1, EVAL);
    holder.admitted();
    let log = daemon.log.clone();
    daemon.stop().expect("graceful exit");
    assert_eq!(
        holder.answer().0,
        ServerMessage::Goodbye {
            reason: GoodbyeReason::Shutdown,
        }
    );
    holder.expect_closed();
    assert!(!path.exists(), "the socket path is removed");
    assert!(
        log.events()
            .iter()
            .any(|event| event.decision == Decision::Shutdown)
    );

    let restarted = Daemon::start_at(path.clone(), config(1, 4));
    let mut client = restarted.client("holder");
    client.acquire(1, EVAL);
    assert_eq!(client.admitted(), (1, 1));
}

#[test]
fn binding_refuses_live_daemons_and_foreign_files() {
    let daemon = Daemon::start(config(1, 1));
    assert!(matches!(
        Listener::bind(&daemon.path),
        Err(BindError::InUse(path)) if path == daemon.path
    ));
    let file = socket_path();
    std::fs::write(&file, b"not a socket").expect("file");
    assert!(matches!(
        Listener::bind(&file),
        Err(BindError::Occupied(path)) if path == file
    ));
    std::fs::remove_file(&file).expect("cleanup");
}

#[test]
fn a_stale_socket_left_by_a_crash_is_replaced() {
    let path = socket_path();
    let stale = std::os::unix::net::UnixListener::bind(&path).expect("stale socket");
    drop(stale);
    let daemon = Daemon::start_at(path, config(1, 1));
    let mut client = daemon.client("ws");
    client.acquire(1, EVAL);
    assert_eq!(client.admitted(), (1, 1));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-003"))]
fn a_silent_connection_is_closed_at_the_hello_deadline() {
    let config = DaemonConfig {
        hello_timeout: Duration::from_millis(50),
        ..config(1, 1)
    };
    let daemon = Daemon::start(config);
    // Only the transport is under test here: the broker tests check the
    // deadline itself, and that connections which said hello survive it, on a
    // fake clock.
    let mut silent = Client::connect(&daemon.path);
    assert_eq!(rejection(silent.answer().0), RejectReason::HelloTimeout);
    silent.expect_closed();
}

#[test]
fn the_socket_is_bound_for_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let daemon = Daemon::start(config(1, 1));
    let mode = std::fs::metadata(&daemon.path)
        .expect("socket")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let staging: Vec<_> = std::fs::read_dir(daemon.path.parent().expect("directory"))
        .expect("listing")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bind"))
        .filter(|entry| {
            let name = daemon
                .path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned();
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!(".{name}"))
        })
        .collect();
    assert!(staging.is_empty(), "no staging name is left behind");
}

/// A machine under constant memory pressure.
struct Strained;

impl PressureSource for Strained {
    fn sample(&mut self) -> Reading {
        Reading::Sample(Sample {
            memory_some_avg10: 80.0,
            io_full_avg60: 0.0,
            mem_available_percent: 50.0,
        })
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-002"))]
fn the_daemon_samples_pressure_and_holds_leases_while_strained() {
    let daemon = Daemon::start_sampling(socket_path(), config(4, 4), Box::new(Strained));
    // The first sample is taken before the first connection is accepted.
    let mut client = daemon.client("ws");
    client.acquire(1, EVAL);
    assert_eq!(client.admitted(), (1, 1));
    client.acquire(2, EVAL);
    let deadline = std::time::Instant::now() + READ_DEADLINE;
    while !daemon
        .log
        .events()
        .iter()
        .any(|event| event.decision == Decision::Queued && event.reason == Reason::Pressure)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "never held for pressure"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let events = daemon.log.events();
    assert_eq!(events[0].decision, Decision::Strained);
    let pressure = events[0].pressure.expect("the causing sample");
    assert_eq!(
        (pressure.memory_some_avg10, pressure.strained),
        (80.0, true)
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-014"))]
fn connections_beyond_twice_the_bound_are_closed_without_a_reply() {
    let config = DaemonConfig {
        max_connections: 1,
        ..config(1, 1)
    };
    let daemon = Daemon::start(config);
    let _first = daemon.client("a");
    let _second = daemon.client("b");
    let mut refused = Client::connect(&daemon.path);
    refused.expect_closed();
    let events = daemon.log.events();
    assert!(
        events
            .iter()
            .any(|event| event.decision == Decision::Rejected
                && event.reason == Reason::ConnectionLimit),
        "the refusal is logged"
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-008"))]
fn activation_variables_for_this_process_name_the_first_passed_descriptor() {
    assert_eq!(
        super::activation_descriptor(Some("42"), Some("1"), 42),
        Ok(Some(3))
    );
    assert_eq!(super::activation_descriptor(None, None, 42), Ok(None));
    assert_eq!(
        super::activation_descriptor(Some("41"), Some("1"), 42),
        Ok(None),
        "variables inherited from a parent's activation are ignored"
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-008"))]
fn an_inherited_socket_is_served_with_its_mode_and_left_in_place() {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path();
    let socket = std::os::unix::net::UnixListener::bind(&path).expect("socket unit's bind");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).expect("mode");
    let listener = Listener::inherit(socket, &path).expect("inherit");
    let daemon = Daemon::serving(
        listener,
        path.clone(),
        config(1, 1),
        Box::new(crate::pressure::NoPressure),
    );
    let mut client = daemon.client("ws");
    client.acquire(1, EVAL);
    assert_eq!(client.admitted(), (1, 1));
    let mode = std::fs::metadata(&path)
        .expect("socket")
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o777,
        0o660,
        "the daemon keeps the unit's permissions"
    );
    daemon.stop().expect("clean stop");
    assert!(
        std::fs::symlink_metadata(&path).is_ok(),
        "the socket unit owns the path"
    );
    std::fs::remove_file(&path).expect("cleanup");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-009"))]
fn activation_with_other_than_one_descriptor_is_refused() {
    use super::ActivationError;
    assert_eq!(
        super::activation_descriptor(Some("42"), Some("2"), 42),
        Err(ActivationError::Count(2))
    );
    assert_eq!(
        super::activation_descriptor(Some("42"), Some("0"), 42),
        Err(ActivationError::Count(0)),
        "activation addressed here never falls back to binding"
    );
    assert_eq!(
        super::activation_descriptor(Some("42"), None, 42),
        Err(ActivationError::Missing)
    );
    assert_eq!(
        super::activation_descriptor(Some("42"), Some("many"), 42),
        Err(ActivationError::Malformed("many".to_owned()))
    );
}

/// Hand `fd` to a listener the way activation does, without checking it.
fn as_listener(fd: impl std::os::fd::IntoRawFd) -> std::os::unix::net::UnixListener {
    use std::os::fd::FromRawFd;
    // SAFETY: the descriptor comes from an object this test owns and gives away.
    unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd.into_raw_fd()) }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-009"))]
fn a_descriptor_that_is_not_a_socket_is_refused() {
    let file = std::fs::File::open("/dev/null").expect("file");
    assert_eq!(
        Listener::inherit(as_listener(file), &socket_path()).err(),
        Some(super::ActivationError::NotSocket)
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-009"))]
fn a_socket_that_is_not_a_listening_unix_stream_is_refused() {
    use super::ActivationError;
    let (connected, _peer) = UnixStream::pair().expect("pair");
    assert_eq!(
        Listener::inherit(as_listener(connected), &socket_path()).err(),
        Some(ActivationError::NotListening)
    );
    let (datagram, _peer) = std::os::unix::net::UnixDatagram::pair().expect("datagram pair");
    assert_eq!(
        Listener::inherit(as_listener(datagram), &socket_path()).err(),
        Some(ActivationError::NotStream)
    );
}
