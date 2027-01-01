use super::{Broker, CloseCause, Effects, Inbound};
use crate::config::DaemonConfig;
use crate::log::{Decision, DecisionEvent, Reason};
use crate::pressure::Sample;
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
            max_build_jobs: 64,
            max_eval_units: 64,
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
                record_key: None,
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
    let acquire = ClientMessage::Acquire {
        request_id: 1,
        lease: EVAL,
        record_key: None,
        estimated_memory_bytes: None,
    };
    let later = start + Duration::from_millis(600);
    let served = broker.receive(2, Inbound::Message(acquire), later);
    assert_eq!(served.sends, [(2, admitted(1, 1, None))]);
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

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-009"))]
fn connections_beyond_the_bound_and_a_full_queue_answer_busy() {
    let config = DaemonConfig {
        max_total: 1,
        max_queued: 1,
        max_connections: 2,
        ..DaemonConfig::default()
    };
    let mut broker = Broker::new(&config);
    let now = Instant::now();
    for id in 1..=3 {
        broker.connect(id, None, now);
        let hello = ClientMessage::Hello {
            version: PROTOCOL,
            identity: format!("ws-{id}"),
            priority: None,
        };
        broker.receive(id, Inbound::Message(hello), now);
    }
    let acquire = |request_id| {
        Inbound::Message(ClientMessage::Acquire {
            request_id,
            lease: EVAL,
            record_key: None,
            estimated_memory_bytes: None,
        })
    };
    let over = broker.receive(3, acquire(1), now);
    assert_eq!(
        over.sends,
        [(
            3,
            ServerMessage::Busy {
                request_id: 1,
                reason: BusyReason::ConnectionLimit,
            }
        )]
    );
    assert_eq!(
        decisions(&over),
        [(Decision::Busy, Reason::ConnectionLimit)]
    );
    broker.receive(1, acquire(1), now);
    broker.receive(2, acquire(1), now);
    let full = broker.receive(2, acquire(2), now);
    assert_eq!(
        full.sends,
        [(
            2,
            ServerMessage::Busy {
                request_id: 2,
                reason: BusyReason::QueueFull,
            }
        )]
    );
    // Once an older connection leaves, the third is within the bound.
    broker.close(1, CloseCause::Disconnected, now);
    let within = broker.receive(3, acquire(2), now);
    assert!(within.sends.is_empty(), "queued behind the waiting request");
    assert_eq!(
        decisions(&within),
        [(Decision::Queued, Reason::CapacityExhausted)]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-001"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-011"))]
fn queued_requests_wait_for_job_slots_and_eval_units() {
    let config = DaemonConfig {
        max_build_jobs: 4,
        max_eval_units: 4,
        max_total: 8,
        planner_eval_weight: 4,
        ..DaemonConfig::default()
    };
    let mut broker = Broker::new(&config);
    let now = Instant::now();
    broker.connect(1, None, now);
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "ws".to_owned(),
        priority: None,
    };
    broker.receive(1, Inbound::Message(hello), now);
    let mut acquire = |request_id, lease| {
        broker
            .receive(
                1,
                Inbound::Message(ClientMessage::Acquire {
                    request_id,
                    lease,
                    record_key: None,
                    estimated_memory_bytes: None,
                }),
                now,
            )
            .sends
    };
    assert_eq!(
        acquire(1, LeaseRequest::Build { slots: 3 }),
        [(1, admitted(1, 1, Some(3)))]
    );
    assert_eq!(
        acquire(2, LeaseRequest::Build { slots: 3 }),
        [(1, admitted(2, 2, Some(1)))]
    );
    let planner = LeaseRequest::Eval {
        eval: EvalKind::Planner,
    };
    assert_eq!(acquire(3, planner), [(1, admitted(3, 3, None))]);
    assert!(acquire(4, LeaseRequest::Build { slots: 1 }).is_empty());
    assert!(acquire(5, EVAL).is_empty());
    assert_eq!(broker.held_units(), (4, 4));
    let released = broker.receive(
        1,
        Inbound::Message(ClientMessage::Release { lease_id: 2 }),
        now,
    );
    assert_eq!(released.sends, [(1, admitted(4, 4, Some(1)))]);
    assert_eq!(released.events[0].slots, Some(1));
    let released = broker.receive(
        1,
        Inbound::Message(ClientMessage::Release { lease_id: 3 }),
        now,
    );
    assert_eq!(released.sends, [(1, admitted(5, 5, None))]);
    assert_eq!(released.events[1].units, Some(1));
    assert_eq!(broker.held_units(), (4, 1));
}

const STRAINED: Sample = Sample {
    memory_some_avg10: 50.0,
    io_full_avg60: 0.0,
    mem_available_percent: 50.0,
};
const CLEAR: Sample = Sample {
    memory_some_avg10: 0.0,
    io_full_avg60: 0.0,
    mem_available_percent: 50.0,
};

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-002"))]
fn strain_holds_new_leases_until_pressure_clears() {
    let mut harness = Harness::new(8, 8);
    harness.join(1, "ws", None);
    assert_eq!(
        harness.acquire(1, 1, EVAL).sends,
        [(1, admitted(1, 1, None))]
    );
    let strained = harness.broker.observe(STRAINED, harness.now);
    assert_eq!(
        decisions(&strained),
        [(Decision::Strained, Reason::Pressure)]
    );
    let snapshot = strained.events[0].pressure.expect("the causing sample");
    assert_eq!(
        (snapshot.memory_some_avg10, snapshot.strained),
        (50.0, true)
    );
    // The identity already holds a lease, so its next request waits.
    let held = harness.acquire(1, 2, BUILD);
    assert!(held.sends.is_empty());
    assert_eq!(decisions(&held), [(Decision::Queued, Reason::Pressure)]);
    assert!(harness.broker.observe(CLEAR, harness.now).sends.is_empty());
    harness.advance(DaemonConfig::default().pressure.hold_down);
    let relieved = harness.broker.observe(CLEAR, harness.now);
    assert_eq!(
        decisions(&relieved),
        [
            (Decision::Relieved, Reason::Pressure),
            (Decision::Admitted, Reason::Capacity),
        ]
    );
    assert_eq!(relieved.sends, [(1, admitted(2, 2, Some(4)))]);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-013"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-016"))]
fn under_strain_an_identity_without_leases_is_admitted_one() {
    let mut harness = Harness::new(8, 8);
    harness.join(1, "busy", None);
    harness.join(2, "idle", None);
    harness.join(3, "idle", None);
    harness.acquire(1, 1, EVAL);
    harness.broker.observe(STRAINED, harness.now);
    let waiting = harness.acquire(1, 2, EVAL);
    assert_eq!(decisions(&waiting), [(Decision::Queued, Reason::Pressure)]);
    // The floor admits ahead of the request that waits for relief, with a
    // single job slot however many are free.
    let floor = harness.acquire(2, 1, BUILD);
    assert_eq!(floor.sends, [(2, admitted(1, 2, Some(1)))]);
    // The identity now holds a lease, on whichever connection it asks.
    let next = harness.acquire(3, 1, EVAL);
    assert_eq!(decisions(&next), [(Decision::Queued, Reason::Pressure)]);
    assert_eq!(harness.broker.lease_count(), 2);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-013"))]
fn the_strain_floor_never_passes_a_hard_cap() {
    let mut harness = Harness::new(1, 8);
    harness.join(1, "first", None);
    harness.join(2, "second", None);
    harness.acquire(1, 1, EVAL);
    harness.broker.observe(STRAINED, harness.now);
    let capped = harness.acquire(2, 1, EVAL);
    assert_eq!(
        decisions(&capped),
        [(Decision::Queued, Reason::CapacityExhausted)]
    );
    // Freed capacity reaches the floor request while still strained.
    let released = harness.send(1, ClientMessage::Release { lease_id: 1 });
    assert_eq!(released.sends, [(2, admitted(1, 2, None))]);
    assert!(harness.broker.strained());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-014"))]
fn connections_beyond_twice_the_bound_are_refused_at_connect() {
    let config = DaemonConfig {
        max_connections: 2,
        ..DaemonConfig::default()
    };
    let mut broker = Broker::new(&config);
    let now = Instant::now();
    for id in 1..=4 {
        let opened = broker.connect(id, Some(1000), now);
        assert_eq!(opened, Effects::default(), "connection {id} opens");
    }
    let refused = broker.connect(5, Some(1000), now);
    assert_eq!(refused.closes, [5]);
    assert!(refused.sends.is_empty());
    assert_eq!(
        decisions(&refused),
        [(Decision::Rejected, Reason::ConnectionLimit)]
    );
    assert_eq!(refused.events[0].peer_uid, Some(1000));
    // A refused connection holds nothing, and a closed one frees its place.
    broker.close(1, CloseCause::Disconnected, now);
    assert_eq!(broker.connect(6, None, now), Effects::default());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-015"))]
fn one_connection_queues_at_most_a_quarter_of_the_queue() {
    let mut harness = Harness::new(1, 8);
    harness.join(1, "a", None);
    harness.join(2, "b", None);
    harness.acquire(1, 1, EVAL);
    for request_id in 2..=3 {
        let queued = harness.acquire(1, request_id, EVAL);
        assert_eq!(
            decisions(&queued),
            [(Decision::Queued, Reason::CapacityExhausted)]
        );
    }
    let over = harness.acquire(1, 4, EVAL);
    assert_eq!(
        over.sends,
        [(
            1,
            ServerMessage::Busy {
                request_id: 4,
                reason: BusyReason::QueueFull,
            }
        )]
    );
    let other = harness.acquire(2, 1, EVAL);
    assert_eq!(
        decisions(&other),
        [(Decision::Queued, Reason::CapacityExhausted)]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-017"))]
fn unreadable_pressure_is_logged_once_and_ends_a_strain() {
    let mut harness = Harness::new(8, 8);
    harness.join(1, "ws", None);
    harness.acquire(1, 1, EVAL);
    harness.broker.observe(STRAINED, harness.now);
    let waiting = harness.acquire(1, 2, EVAL);
    assert_eq!(decisions(&waiting), [(Decision::Queued, Reason::Pressure)]);
    let lost = harness.broker.unsampled(harness.now);
    assert_eq!(
        decisions(&lost),
        [
            (Decision::Unsampled, Reason::PressureUnavailable),
            (Decision::Relieved, Reason::PressureUnavailable),
            (Decision::Admitted, Reason::Capacity),
        ]
    );
    assert_eq!(lost.sends, [(1, admitted(2, 2, None))]);
    assert!(!harness.broker.strained());
    // The outage is logged once; a sample that returns starts a new one.
    assert_eq!(harness.broker.unsampled(harness.now), Effects::default());
    harness.broker.observe(CLEAR, harness.now);
    assert_eq!(
        decisions(&harness.broker.unsampled(harness.now)),
        [(Decision::Unsampled, Reason::PressureUnavailable)]
    );
}

/// The snapshot sections over a fake clock: exact fields, no sleeps.
fn status_config() -> DaemonConfig {
    DaemonConfig {
        heartbeat_interval: HEARTBEAT,
        max_total: 1,
        max_queued: 4,
        max_build_jobs: 8,
        max_eval_units: 4,
        ..DaemonConfig::default()
    }
}

fn default_thresholds() -> crate::status::ThresholdsReport {
    crate::status::PressureState::thresholds_of(&crate::config::PressureThresholds::default())
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-002"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-004"))]
fn the_snapshot_reports_daemon_rows_and_totals_exactly() {
    use crate::status::{CapsReport, CheckRow, Cumulative, KindTotals};
    let config = status_config();
    let start = Instant::now();
    let mut broker = Broker::with_version_at(&config, PROTOCOL, start);
    broker.set_socket_path(std::path::PathBuf::from("/run/bloomery/daemon.sock"));
    broker.connect(1, Some(1001), start);
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "holder".to_owned(),
        priority: Some(Priority::Interactive),
    };
    broker.receive(1, Inbound::Message(hello), start);
    broker.connect(2, Some(1002), start);
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "waiter".to_owned(),
        priority: None,
    };
    broker.receive(2, Inbound::Message(hello), start);
    // The build lease fills the only slot; the eval queues behind it.
    broker.receive(
        1,
        Inbound::Message(ClientMessage::Acquire {
            request_id: 1,
            lease: LeaseRequest::Build { slots: 4 },
            record_key: None,
            estimated_memory_bytes: None,
        }),
        start,
    );
    broker.receive(
        2,
        Inbound::Message(ClientMessage::Acquire {
            request_id: 1,
            lease: EVAL,
            record_key: None,
            estimated_memory_bytes: None,
        }),
        start,
    );
    let now = start + Duration::from_secs(2);
    assert_eq!(
        broker.snapshot(now),
        crate::status::Snapshot {
            daemon: crate::status::DaemonState {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: PROTOCOL,
                socket_path: Some(std::path::PathBuf::from("/run/bloomery/daemon.sock")),
                uptime_ms: 2000,
                caps: CapsReport {
                    build_jobs: 8,
                    eval_units: 4,
                    total_leases: 1,
                    planner_eval_weight: 4,
                    queued_requests: 4,
                    connections: 64,
                },
                cumulative: Cumulative {
                    eval: KindTotals {
                        admitted: 0,
                        queued: 1,
                        released: 0,
                        reclaimed: 0,
                    },
                    build: KindTotals {
                        admitted: 1,
                        queued: 0,
                        released: 0,
                        reclaimed: 0,
                    },
                },
            },
            pressure: crate::status::PressureState {
                memory_some_avg10: None,
                io_full_avg60: None,
                mem_available_percent: None,
                strained: false,
                strained_ms: 0,
                thresholds: default_thresholds(),
            },
            checks: vec![
                CheckRow {
                    identity: "holder".to_owned(),
                    peer_uid: Some(1001),
                    priority: Priority::Interactive,
                    requested_slots: Some(4),
                    job_slots: 4,
                    eval_units: 0,
                    leases_eval: 0,
                    leases_build: 1,
                    queued: 0,
                    queued_wait_ms: 0,
                    last_activity_ms: 2000,
                },
                CheckRow {
                    identity: "waiter".to_owned(),
                    peer_uid: Some(1002),
                    priority: Priority::Normal,
                    requested_slots: Some(0),
                    job_slots: 0,
                    eval_units: 0,
                    leases_eval: 0,
                    leases_build: 0,
                    queued: 1,
                    queued_wait_ms: 2000,
                    last_activity_ms: 2000,
                },
            ],
            totals: crate::status::Totals {
                build_jobs_held: 4,
                build_jobs_cap: 8,
                eval_units_held: 0,
                eval_units_cap: 4,
                leases_eval: 0,
                leases_build: 1,
                leases_held: 1,
                leases_cap: 1,
                queued_eval: Some(1),
                queued_build: Some(0),
                queue_depth: 1,
                queue_wait_ms: 2000,
                connections: 2,
            },
        }
    );
    // Releasing reclaims the build and admits the queued eval; closing the
    // waiter then reclaims its eval lease.
    broker.receive(
        1,
        Inbound::Message(ClientMessage::Release { lease_id: 1 }),
        now,
    );
    broker.close(2, CloseCause::Disconnected, now);
    let snapshot = broker.snapshot(now);
    assert_eq!(
        snapshot.daemon.cumulative,
        Cumulative {
            eval: KindTotals {
                admitted: 1,
                queued: 1,
                released: 0,
                reclaimed: 1,
            },
            build: KindTotals {
                admitted: 1,
                queued: 0,
                released: 1,
                reclaimed: 0,
            },
        }
    );
    assert_eq!(snapshot.totals.leases_held, 0);
    assert_eq!(snapshot.totals.queue_depth, 0);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-003"))]
fn the_pressure_section_tracks_samples_and_time_strained() {
    let config = DaemonConfig {
        heartbeat_interval: HEARTBEAT,
        pressure: crate::config::PressureThresholds {
            hold_down: Duration::from_secs(1),
            ..Default::default()
        },
        ..DaemonConfig::default()
    };
    let start = Instant::now();
    let mut broker = Broker::with_version_at(&config, PROTOCOL, start);
    let empty = broker.snapshot(start);
    assert_eq!(empty.pressure.memory_some_avg10, None);
    assert_eq!(empty.pressure.strained_ms, 0);

    let thresholds = crate::status::PressureState::thresholds_of(&config.pressure);
    let strained_at = start + Duration::from_secs(1);
    broker.observe(STRAINED, strained_at);
    let held = broker.snapshot(strained_at + Duration::from_millis(1500));
    assert_eq!(held.pressure.memory_some_avg10, Some(50.0));
    assert_eq!(held.pressure.io_full_avg60, Some(0.0));
    assert_eq!(held.pressure.mem_available_percent, Some(50.0));
    assert!(held.pressure.strained);
    assert_eq!(held.pressure.strained_ms, 1500);
    assert_eq!(held.pressure.thresholds, thresholds);

    // The clear sample starts the hold-down; the strain ends one window later.
    broker.observe(CLEAR, strained_at + Duration::from_secs(2));
    let waiting = broker.snapshot(strained_at + Duration::from_millis(2500));
    assert!(waiting.pressure.strained);
    assert_eq!(waiting.pressure.strained_ms, 2500);
    broker.observe(CLEAR, strained_at + Duration::from_secs(3));
    let relieved = broker.snapshot(strained_at + Duration::from_secs(3));
    assert!(!relieved.pressure.strained);
    // The strain ran from `strained_at` to the relieving sample: three seconds.
    assert_eq!(relieved.pressure.strained_ms, 3000);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-001"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-005"))]
fn a_status_request_answers_one_snapshot_and_changes_no_admission_state() {
    use crate::status::{CheckRow, Cumulative, KindTotals};
    let config = status_config();
    let start = Instant::now();
    let mut broker = Broker::with_version_at(&config, PROTOCOL, start);
    broker.connect(1, Some(1001), start);
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "holder".to_owned(),
        priority: None,
    };
    broker.receive(1, Inbound::Message(hello), start);
    broker.receive(
        1,
        Inbound::Message(ClientMessage::Acquire {
            request_id: 1,
            lease: EVAL,
            record_key: None,
            estimated_memory_bytes: None,
        }),
        start,
    );
    let before = broker.snapshot(start);
    let effects = broker.receive(1, Inbound::Message(ClientMessage::Status), start);
    assert!(effects.closes.is_empty(), "{:#?}", effects.closes);
    // The only decision the request produces is nothing at all.
    assert!(effects.events.is_empty(), "{:?}", effects.events);
    assert_eq!(
        effects.sends,
        [(
            1,
            ServerMessage::Snapshot(Box::new(crate::status::Snapshot {
                daemon: crate::status::DaemonState {
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    protocol_version: PROTOCOL,
                    socket_path: None,
                    uptime_ms: 0,
                    caps: crate::status::CapsReport {
                        build_jobs: 8,
                        eval_units: 4,
                        total_leases: 1,
                        planner_eval_weight: 4,
                        queued_requests: 4,
                        connections: 64,
                    },
                    cumulative: Cumulative {
                        eval: KindTotals {
                            admitted: 1,
                            queued: 0,
                            released: 0,
                            reclaimed: 0,
                        },
                        build: KindTotals::default(),
                    },
                },
                pressure: crate::status::PressureState {
                    memory_some_avg10: None,
                    io_full_avg60: None,
                    mem_available_percent: None,
                    strained: false,
                    strained_ms: 0,
                    thresholds: default_thresholds(),
                },
                checks: vec![CheckRow {
                    identity: "holder".to_owned(),
                    peer_uid: Some(1001),
                    priority: Priority::Normal,
                    requested_slots: Some(0),
                    job_slots: 0,
                    eval_units: 1,
                    leases_eval: 1,
                    leases_build: 0,
                    queued: 0,
                    queued_wait_ms: 0,
                    last_activity_ms: 0,
                }],
                totals: crate::status::Totals {
                    build_jobs_held: 0,
                    build_jobs_cap: 8,
                    eval_units_held: 1,
                    eval_units_cap: 4,
                    leases_eval: 1,
                    leases_build: 0,
                    leases_held: 1,
                    leases_cap: 1,
                    queued_eval: Some(0),
                    queued_build: Some(0),
                    queue_depth: 0,
                    queue_wait_ms: 0,
                    connections: 1,
                },
            }))
        )]
    );
    // Reading the snapshot left every piece of admission state untouched.
    assert_eq!(broker.snapshot(start), before);
    assert_eq!(broker.lease_count(), 1);
    assert_eq!(broker.queued_count(), 0);
    assert_eq!(broker.held_units(), (0, 1));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-001"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-STATUS-005"))]
fn a_refused_status_next_to_a_queued_waiter_changes_no_admission_state() {
    // A strained machine with a queued waiter: the waiter holds one lease,
    // so strain keeps its second request waiting.
    let config = DaemonConfig {
        heartbeat_interval: HEARTBEAT,
        max_total: 2,
        max_queued: 4,
        pressure: crate::config::PressureThresholds {
            hold_down: Duration::from_secs(1),
            ..Default::default()
        },
        ..DaemonConfig::default()
    };
    let start = Instant::now();
    let mut broker = Broker::with_version_at(&config, PROTOCOL, start);
    broker.observe(STRAINED, start);
    broker.connect(1, Some(1001), start);
    broker.receive(
        1,
        Inbound::Message(ClientMessage::Hello {
            version: PROTOCOL,
            identity: "waiter".to_owned(),
            priority: None,
        }),
        start,
    );
    // Under strain the waiter is admitted its one lease; the second queues.
    broker.receive(
        1,
        Inbound::Message(ClientMessage::Acquire {
            request_id: 1,
            lease: EVAL,
            record_key: None,
            estimated_memory_bytes: None,
        }),
        start,
    );
    broker.receive(
        1,
        Inbound::Message(ClientMessage::Acquire {
            request_id: 2,
            lease: EVAL,
            record_key: None,
            estimated_memory_bytes: None,
        }),
        start,
    );
    assert_eq!(broker.lease_count(), 1);
    assert_eq!(broker.queued_count(), 1);
    // A separate status connection that negotiated below the status minor.
    broker.connect(2, Some(1002), start);
    broker.receive(
        2,
        Inbound::Message(ClientMessage::Hello {
            version: Version { major: 1, minor: 0 },
            identity: "old reader".to_owned(),
            priority: None,
        }),
        start,
    );
    let before = broker.snapshot(start);
    // The refusal answers and touches nothing else: no close, no reclaim,
    // no drain behind the waiter.
    let effects = broker.receive(2, Inbound::Message(ClientMessage::Status), start);
    assert!(
        matches!(
            effects.sends.as_slice(),
            [(
                2,
                ServerMessage::Reject {
                    reason: RejectReason::Protocol,
                    message,
                }
            )] if message.contains("minor version 1")
        ),
        "{:#?}",
        effects.sends
    );
    assert!(effects.closes.is_empty(), "{:#?}", effects.closes);
    assert_eq!(
        decisions(&effects),
        [(Decision::Rejected, Reason::Protocol)]
    );
    // The snapshot and every piece of admission state are unchanged.
    assert_eq!(broker.snapshot(start), before);
    assert_eq!(broker.lease_count(), 1);
    assert_eq!(broker.queued_count(), 1);
    assert_eq!(broker.held_units(), (0, 1));
    assert!(broker.strained());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-018"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-019"))]
fn saturated_builds_leave_the_planner_and_small_evals_running() {
    let mut h = Harness::new(32, 256);
    h.broker = Broker::new(&DaemonConfig {
        max_build_jobs: 32,
        max_eval_units: 4,
        ..DaemonConfig::default()
    });
    for id in 1..=3 {
        h.join(id, &format!("check-{id}"), None);
    }
    let batch = LeaseRequest::Build { slots: 32 };
    let planner = LeaseRequest::Eval {
        eval: EvalKind::Planner,
    };
    assert_eq!(
        h.acquire(1, 1, LeaseRequest::Build { slots: 1 }).sends,
        [(1, admitted(1, 1, Some(1)))]
    );
    assert_eq!(
        h.acquire(2, 1, batch).sends,
        [(2, admitted(1, 2, Some(31)))]
    );
    assert!(h.acquire(3, 1, batch).sends.is_empty());
    assert_eq!(h.acquire(3, 2, planner).sends, [(3, admitted(2, 3, None))]);
    assert!(h.acquire(3, 3, EVAL).sends.is_empty());
    let snapshot = h.broker.snapshot(h.now);
    assert_eq!(
        (snapshot.totals.queued_build, snapshot.totals.queued_eval),
        (Some(1), Some(1))
    );
    assert_eq!(snapshot.checks[2].requested_slots, Some(32));
    assert_eq!(snapshot.checks[2].job_slots, 0);
    assert_eq!(
        h.send(3, ClientMessage::Release { lease_id: 3 }).sends,
        [(3, admitted(3, 4, None))]
    );
    assert_eq!(
        h.send(2, ClientMessage::Release { lease_id: 2 }).sends,
        [(3, admitted(1, 5, Some(31)))]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-018"))]
fn a_build_can_pass_a_waiting_planner_but_a_small_eval_cannot() {
    let mut h = Harness::new(128, 256);
    h.join(1, "run", None);
    for id in 1..=61 {
        h.acquire(1, id, EVAL);
    }
    let planner = LeaseRequest::Eval {
        eval: EvalKind::Planner,
    };
    assert!(h.acquire(1, 62, planner).sends.is_empty());
    assert!(h.acquire(1, 63, EVAL).sends.is_empty());
    assert_eq!(
        h.acquire(1, 64, BUILD).sends,
        [(1, admitted(64, 62, Some(4)))]
    );
    assert_eq!(
        h.send(1, ClientMessage::Release { lease_id: 1 }).sends,
        [(1, admitted(62, 63, None))]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-019"))]
fn build_shares_count_checks_once_including_waiters_and_respect_the_ceiling() {
    for (checks, ceiling, expected) in [(1, 64, 64), (2, 64, 32), (4, 64, 16), (1, 7, 7)] {
        let mut h = Harness::new(32, 256);
        h.broker = Broker::new(&DaemonConfig {
            max_build_jobs: 64,
            max_slots_per_lease: ceiling,
            ..DaemonConfig::default()
        });
        h.join(1, "first", None);
        let batch = LeaseRequest::Build { slots: 64 };
        assert_eq!(
            h.acquire(1, 1, batch).sends,
            [(1, admitted(1, 1, Some(ceiling)))]
        );
        if checks == 1 {
            assert_eq!(h.broker.held_units().0, expected);
            continue;
        }
        for id in 2..=checks + 1 {
            h.join(id, &format!("check-{id}"), None);
            assert!(h.acquire(id, 1, batch).sends.is_empty());
        }
        assert!(h.acquire(2, 2, batch).sends.is_empty());
        let grants = h.send(1, ClientMessage::Release { lease_id: 1 }).sends;
        assert_eq!(
            grants,
            (2..=checks + 1)
                .map(|id| (id, admitted(1, id, Some(expected))))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-018"))]
fn default_total_leaves_room_for_the_planner() {
    let mut h = Harness::new(32, 256);
    let config = crate::config::parse("[admission]\nmaxBuildJobs = 48").unwrap();
    h.broker = Broker::new(&config);
    h.join(1, "build", None);
    for id in 1..=48 {
        assert_eq!(
            h.acquire(1, id, LeaseRequest::Build { slots: 1 })
                .sends
                .len(),
            1
        );
    }
    let planner = LeaseRequest::Eval {
        eval: EvalKind::Planner,
    };
    assert_eq!(
        h.acquire(1, 49, planner).sends,
        [(1, admitted(49, 49, None))]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-019"))]
fn concurrent_leases_share_one_checks_budget() {
    let mut h = Harness::new(32, 256);
    h.broker = Broker::new(&DaemonConfig {
        max_build_jobs: 32,
        ..Default::default()
    });
    for id in 1..=3 {
        h.join(id, &format!("run-{id}"), None);
    }
    let batch = LeaseRequest::Build { slots: 32 };
    h.acquire(1, 1, batch);
    h.acquire(2, 1, LeaseRequest::Build { slots: 10 });
    h.acquire(2, 2, batch);
    h.acquire(2, 3, batch);
    h.acquire(3, 1, batch);
    assert_eq!(
        h.send(1, ClientMessage::Release { lease_id: 1 }).sends,
        [
            (2, admitted(1, 2, Some(10))),
            (2, admitted(2, 3, Some(6))),
            (3, admitted(1, 4, Some(16))),
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-019"))]
fn uneven_capacity_distributes_remainders_in_queue_order() {
    let mut h = Harness::new(32, 256);
    h.broker = Broker::new(&DaemonConfig {
        max_build_jobs: 10,
        ..Default::default()
    });
    for id in 1..=4 {
        h.join(id, &format!("check-{id}"), None);
        h.acquire(id, 1, LeaseRequest::Build { slots: 10 });
    }
    assert_eq!(
        h.send(1, ClientMessage::Release { lease_id: 1 }).sends,
        [
            (2, admitted(1, 2, Some(4))),
            (3, admitted(1, 3, Some(3))),
            (4, admitted(1, 4, Some(3))),
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-019"))]
fn a_queued_renewal_at_the_common_share_gets_the_spare_slot() {
    let mut h = Harness::new(32, 256);
    h.broker = Broker::new(&DaemonConfig {
        max_build_jobs: 3,
        ..Default::default()
    });
    h.join(1, "first", None);
    h.join(2, "second", None);
    let build = LeaseRequest::Build { slots: 2 };
    h.acquire(1, 1, build);
    h.acquire(2, 1, build);
    assert!(h.acquire(1, 2, build).sends.is_empty());
    assert!(h.acquire(2, 2, build).sends.is_empty());
    assert_eq!(
        h.send(1, ClientMessage::Release { lease_id: 1 }).sends,
        [(1, admitted(2, 3, Some(1))), (2, admitted(2, 4, Some(1)))],
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-024"))]
fn matching_records_wait_for_release_or_disconnect_without_blocking_other_work() {
    let mut h = Harness::new(16, 16);
    let request = |key| ClientMessage::Acquire {
        request_id: 1,
        lease: EVAL,
        estimated_memory_bytes: None,
        record_key: Some(key),
    };
    for id in 1..=8 {
        let uid = match id {
            5 => Some(11),
            6 | 7 => None,
            _ => Some(10),
        };
        h.broker.connect(id, uid, h.now);
        h.send(
            id,
            ClientMessage::Hello {
                version: if id == 8 {
                    Version { major: 1, minor: 1 }
                } else {
                    PROTOCOL
                },
                identity: format!("check-{id}"),
                priority: None,
            },
        );
    }
    assert_eq!(h.send(1, request(42)).sends, [(1, admitted(1, 1, None))]);
    assert!(h.send(2, request(42)).sends.is_empty());
    assert!(h.send(3, request(42)).sends.is_empty());
    assert_eq!(h.send(4, request(43)).sends, [(4, admitted(1, 2, None))]);
    for id in 5..=8 {
        assert_eq!(
            h.send(id, request(42)).sends,
            [(id, admitted(1, id - 2, None))]
        );
    }
    assert_eq!(
        h.send(1, ClientMessage::Release { lease_id: 1 }).sends,
        [(2, admitted(1, 7, None))]
    );
    assert_eq!(
        h.broker.close(2, CloseCause::Disconnected, h.now).sends,
        [(3, admitted(1, 8, None))]
    );
}
