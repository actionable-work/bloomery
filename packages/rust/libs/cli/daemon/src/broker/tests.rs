use super::{Broker, CloseCause, Effects, Inbound};
use crate::config::DaemonConfig;
use crate::log::{Decision, DecisionEvent, Reason};
use crate::protocol::{
    BusyReason, ClientMessage, EvalKind, GoodbyeReason, LeaseKind, LeaseRequest, PROTOCOL,
    Priority, RejectReason, ServerMessage, Version, negotiate,
};
use std::time::{Duration, Instant};

const HEARTBEAT: Duration = Duration::from_millis(100);

/// A broker with a fake clock that advances only when a test says so.
struct Harness {
    broker: Broker,
    now: Instant,
}

impl Harness {
    fn new(max_total: usize, max_queued: usize) -> Self {
        let config = DaemonConfig {
            heartbeat_interval: HEARTBEAT,
            max_total,
            max_queued,
            ..DaemonConfig::default()
        };
        Self {
            broker: Broker::new(&config),
            now: Instant::now(),
        }
    }

    fn advance(&mut self, by: Duration) {
        self.now += by;
    }

    fn send(&mut self, id: u64, message: ClientMessage) -> Effects {
        self.broker.receive(id, Inbound::Message(message), self.now)
    }

    fn join(&mut self, id: u64, identity: &str, priority: Option<Priority>) -> Effects {
        self.broker.connect(id, Some(1000 + id as u32), self.now);
        self.send(
            id,
            ClientMessage::Hello {
                version: PROTOCOL,
                identity: identity.to_owned(),
                priority,
            },
        )
    }

    fn acquire(&mut self, id: u64, request_id: u64, lease: LeaseRequest) -> Effects {
        self.send(
            id,
            ClientMessage::Acquire {
                request_id,
                lease,
                estimated_memory_bytes: Some(1 << 30),
            },
        )
    }
}

const EVAL: LeaseRequest = LeaseRequest::Eval {
    eval: EvalKind::Catalog,
};
const BUILD: LeaseRequest = LeaseRequest::Build { slots: 4 };

fn admitted(request_id: u64, lease_id: u64, slots: Option<u32>) -> ServerMessage {
    ServerMessage::Admitted {
        request_id,
        lease_id,
        slots,
    }
}

fn decisions(effects: &Effects) -> Vec<(Decision, Reason)> {
    effects
        .events
        .iter()
        .map(|event| (event.decision, event.reason))
        .collect()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-001"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-006"))]
fn negotiation_picks_the_lower_minor_and_refuses_another_major() {
    let daemon = Version { major: 1, minor: 3 };
    let older = Version { major: 1, minor: 1 };
    let newer = Version { major: 1, minor: 7 };
    assert_eq!(negotiate(daemon, older), Ok(older));
    assert_eq!(negotiate(daemon, newer), Ok(daemon));
    let mismatch = negotiate(daemon, Version { major: 2, minor: 0 }).unwrap_err();
    assert_eq!((mismatch.daemon, mismatch.client), (1, 2));
    let message = mismatch.message();
    assert!(message.contains("major version 2"), "{message}");
    assert!(message.contains("major version 1"), "{message}");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-001"))]
fn hello_is_answered_with_the_negotiated_welcome() {
    let config = DaemonConfig {
        heartbeat_interval: HEARTBEAT,
        ..DaemonConfig::default()
    };
    let mut broker = Broker::with_version(&config, Version { major: 1, minor: 2 });
    let now = Instant::now();
    broker.connect(1, None, now);
    let hello = ClientMessage::Hello {
        version: Version { major: 1, minor: 1 },
        identity: "ws".to_owned(),
        priority: None,
    };
    let effects = broker.receive(1, Inbound::Message(hello), now);
    assert_eq!(
        effects.sends,
        [(
            1,
            ServerMessage::Welcome {
                version: Version { major: 1, minor: 1 },
                lease_kinds: vec![LeaseKind::Eval, LeaseKind::Build],
                heartbeat_interval_ms: 100,
            }
        )]
    );
    assert!(effects.closes.is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-001"))]
fn lease_messages_before_hello_are_rejected() {
    let mut harness = Harness::new(1, 1);
    harness.broker.connect(1, None, harness.now);
    let effects = harness.acquire(1, 1, EVAL);
    assert!(matches!(
        effects.sends.as_slice(),
        [(
            1,
            ServerMessage::Reject {
                reason: RejectReason::Protocol,
                ..
            }
        )]
    ));
    assert_eq!(effects.closes, [1]);
    assert_eq!(harness.broker.lease_count(), 0);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-002"))]
fn hello_identity_and_priority_reach_decisions_with_the_peer() {
    let mut harness = Harness::new(2, 1);
    harness.join(1, "/work/a run-1", Some(Priority::Interactive));
    harness.join(2, "/work/b run-2", None);
    let first = harness.acquire(1, 1, EVAL);
    let second = harness.acquire(2, 1, EVAL);
    let event: &DecisionEvent = &first.events[0];
    assert_eq!(event.identity.as_deref(), Some("/work/a run-1"));
    assert_eq!(event.priority, Some(Priority::Interactive));
    assert_eq!(event.peer_uid, Some(1001));
    let event = &second.events[0];
    assert_eq!(event.identity.as_deref(), Some("/work/b run-2"));
    assert_eq!(event.priority, Some(Priority::Normal));
    assert_eq!(event.peer_uid, Some(1002));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-003"))]
fn every_acquire_gets_one_answer_carrying_its_request_id() {
    let mut harness = Harness::new(1, 1);
    harness.join(1, "ws", None);
    assert_eq!(
        harness.acquire(1, 7, BUILD).sends,
        [(1, admitted(7, 1, Some(4)))]
    );
    let queued = harness.acquire(1, 9, EVAL);
    assert!(queued.sends.is_empty());
    assert_eq!(
        harness.acquire(1, 11, EVAL).sends,
        [(
            1,
            ServerMessage::Busy {
                request_id: 11,
                reason: BusyReason::QueueFull,
            }
        )]
    );
    let released = harness.send(1, ClientMessage::Release { lease_id: 1 });
    assert_eq!(released.sends, [(1, admitted(9, 2, None))]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-003"))]
fn reused_in_flight_request_ids_and_empty_builds_are_protocol_errors() {
    let mut harness = Harness::new(1, 4);
    harness.join(1, "ws", None);
    harness.join(2, "other", None);
    harness.acquire(1, 1, EVAL);
    harness.acquire(2, 5, EVAL);
    let duplicate = harness.acquire(2, 5, EVAL);
    assert!(matches!(
        duplicate.sends.as_slice(),
        [(
            2,
            ServerMessage::Reject {
                reason: RejectReason::Protocol,
                ..
            }
        )]
    ));
    harness.join(3, "third", None);
    let empty = harness.acquire(3, 1, LeaseRequest::Build { slots: 0 });
    assert!(matches!(
        empty.sends.as_slice(),
        [(
            3,
            ServerMessage::Reject {
                reason: RejectReason::Protocol,
                ..
            }
        )]
    ));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-004"))]
fn release_admits_the_oldest_waiting_request_at_once() {
    let mut harness = Harness::new(1, 4);
    for id in 1..=3 {
        harness.join(id, "ws", None);
    }
    harness.acquire(1, 1, BUILD);
    harness.acquire(2, 1, EVAL);
    harness.acquire(3, 1, EVAL);
    assert_eq!(harness.broker.queued_count(), 2);
    let released = harness.send(1, ClientMessage::Release { lease_id: 1 });
    assert_eq!(released.sends, [(2, admitted(1, 2, None))]);
    assert_eq!(
        decisions(&released),
        [
            (Decision::Released, Reason::ClientRelease),
            (Decision::Admitted, Reason::Capacity),
        ]
    );
    let released = harness.send(2, ClientMessage::Release { lease_id: 2 });
    assert_eq!(released.sends, [(3, admitted(1, 3, None))]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-004"))]
fn releasing_a_lease_held_elsewhere_is_a_protocol_error() {
    let mut harness = Harness::new(2, 1);
    harness.join(1, "ws", None);
    harness.join(2, "other", None);
    harness.acquire(1, 1, EVAL);
    let effects = harness.send(2, ClientMessage::Release { lease_id: 1 });
    assert!(matches!(
        effects.sends.as_slice(),
        [(
            2,
            ServerMessage::Reject {
                reason: RejectReason::Protocol,
                ..
            }
        )]
    ));
    assert_eq!(harness.broker.lease_count(), 1);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-005"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-004"))]
fn closing_reclaims_leases_and_discards_queued_requests() {
    let mut harness = Harness::new(2, 4);
    harness.join(1, "holder", None);
    harness.join(2, "waiter", None);
    harness.acquire(1, 1, BUILD);
    harness.acquire(1, 2, EVAL);
    harness.acquire(1, 3, EVAL);
    harness.acquire(2, 1, BUILD);
    let effects = harness
        .broker
        .close(1, CloseCause::Disconnected, harness.now);
    assert_eq!(
        decisions(&effects),
        [
            (Decision::Reclaimed, Reason::Disconnected),
            (Decision::Reclaimed, Reason::Disconnected),
            (Decision::Discarded, Reason::Disconnected),
            (Decision::Admitted, Reason::Capacity),
        ]
    );
    let reclaimed = &effects.events[0];
    assert_eq!(reclaimed.identity.as_deref(), Some("holder"));
    assert_eq!(reclaimed.peer_uid, Some(1001));
    assert_eq!(reclaimed.lease_kind, Some(LeaseKind::Build));
    assert_eq!((reclaimed.lease_id, reclaimed.slots), (Some(1), Some(4)));
    assert_eq!(reclaimed.pressure, None);
    assert_eq!(effects.sends, [(2, admitted(1, 3, Some(4)))]);
    assert_eq!(effects.closes, [1]);
    assert_eq!(harness.broker.lease_count(), 1);
    assert_eq!(harness.broker.queued_count(), 0);
    let again = harness
        .broker
        .close(1, CloseCause::Disconnected, harness.now);
    assert_eq!(again, Effects::default());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-004"))]
fn admissions_denials_and_rejections_are_logged_with_their_reason() {
    let mut harness = Harness::new(1, 1);
    harness.join(1, "ws", None);
    assert_eq!(
        decisions(&harness.acquire(1, 1, EVAL)),
        [(Decision::Admitted, Reason::Capacity)]
    );
    assert_eq!(
        decisions(&harness.acquire(1, 2, EVAL)),
        [(Decision::Queued, Reason::CapacityExhausted)]
    );
    let busy = harness.acquire(1, 3, BUILD);
    assert_eq!(decisions(&busy), [(Decision::Busy, Reason::QueueFull)]);
    assert_eq!(busy.events[0].request_id, Some(3));
    assert_eq!(busy.events[0].lease_kind, Some(LeaseKind::Build));
    let malformed = harness
        .broker
        .receive(1, Inbound::Malformed("bad".to_owned()), harness.now);
    assert_eq!(
        decisions(&malformed),
        [
            (Decision::Rejected, Reason::Malformed),
            (Decision::Reclaimed, Reason::Malformed),
            (Decision::Discarded, Reason::Malformed),
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-009"))]
fn heartbeats_follow_an_interval_of_silence() {
    let mut harness = Harness::new(1, 4);
    harness.join(1, "holder", None);
    harness.join(2, "waiter", None);
    harness.broker.connect(3, None, harness.now);
    harness.acquire(1, 1, EVAL);
    harness.acquire(2, 1, EVAL);
    harness.advance(HEARTBEAT / 2);
    assert!(harness.broker.tick(harness.now).sends.is_empty());
    harness.advance(HEARTBEAT / 2);
    let beats = harness.broker.tick(harness.now).sends;
    assert_eq!(
        beats,
        [(1, ServerMessage::Heartbeat), (2, ServerMessage::Heartbeat)]
    );
    assert!(harness.broker.tick(harness.now).sends.is_empty());
    harness.advance(HEARTBEAT);
    assert_eq!(harness.broker.tick(harness.now).sends.len(), 2);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-006"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-007"))]
fn shutdown_says_goodbye_and_forgets_every_lease() {
    let mut harness = Harness::new(1, 4);
    harness.join(1, "holder", None);
    harness.join(2, "waiter", None);
    harness.acquire(1, 1, EVAL);
    harness.acquire(2, 1, EVAL);
    let effects = harness.broker.shutdown(harness.now);
    let goodbye = ServerMessage::Goodbye {
        reason: GoodbyeReason::Shutdown,
    };
    assert_eq!(effects.sends, [(1, goodbye.clone()), (2, goodbye)]);
    assert_eq!(effects.closes, [1, 2]);
    assert_eq!(decisions(&effects), [(Decision::Shutdown, Reason::Signal)]);
    assert_eq!(
        (harness.broker.lease_count(), harness.broker.queued_count()),
        (0, 0)
    );
    harness.join(3, "after", None);
    assert_eq!(
        harness.acquire(3, 1, EVAL).sends,
        [(3, admitted(1, 2, None))]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-DAEMON-003"))]
fn a_connection_without_hello_is_closed_at_the_hello_deadline() {
    let config = DaemonConfig {
        hello_timeout: Duration::from_millis(500),
        ..DaemonConfig::default()
    };
    let mut broker = Broker::new(&config);
    let start = Instant::now();
    broker.connect(1, None, start);
    broker.connect(2, None, start);
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "ws".to_owned(),
        priority: None,
    };
    broker.receive(2, Inbound::Message(hello), start);
    assert!(
        broker
            .tick(start + Duration::from_millis(499))
            .closes
            .is_empty()
    );
    let effects = broker.tick(start + Duration::from_millis(500));
    assert!(matches!(
        effects.sends.as_slice(),
        [(
            1,
            ServerMessage::Reject {
                reason: RejectReason::HelloTimeout,
                ..
            }
        )]
    ));
    assert_eq!(effects.closes, [1]);
    assert_eq!(
        decisions(&effects),
        [(Decision::Rejected, Reason::HelloTimeout)]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-PROTOCOL-002"))]
fn an_identity_over_the_limit_is_rejected() {
    let mut harness = Harness::new(1, 1);
    let limit = crate::protocol::MAX_IDENTITY_BYTES;
    let accepted = harness.join(1, &"a".repeat(limit), None);
    assert!(matches!(
        accepted.sends.as_slice(),
        [(1, ServerMessage::Welcome { .. })]
    ));
    let rejected = harness.join(2, &"a".repeat(limit + 1), None);
    assert!(matches!(
        rejected.sends.as_slice(),
        [(
            2,
            ServerMessage::Reject {
                reason: RejectReason::IdentityTooLong,
                ..
            }
        )]
    ));
    assert_eq!(rejected.closes, [2]);
}
