//! The admission core: connections, leases and the waiting queue.
//!
//! The broker performs no I/O and reads no clock. The transport feeds it
//! connection events with the current instant and carries out the returned
//! [`Effects`], which keeps every decision testable with a fake clock. Lease
//! state lives only in this value, so a restarted daemon starts empty.

use crate::config::{DaemonConfig, PressureThresholds};
use crate::leases::{Caps, Grant, Ledger};
use crate::log::{ConnectionId, Decision, DecisionEvent, PressureSnapshot, Reason};
use crate::pressure::{Sample, Strain};
use crate::protocol::{
    BusyReason, ClientMessage, EvalKind, GoodbyeReason, LeaseId, LeaseKind, LeaseRequest,
    MAX_IDENTITY_BYTES, PROTOCOL, Priority, RECORD_MINOR, RejectReason, RequestId, STATUS_MINOR,
    ServerMessage, Version, negotiate,
};
use crate::status::{
    CapsReport, CheckRow, Cumulative, DaemonState, KindTotals, PressureState, Snapshot, Totals,
};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn thresholds_of(limits: &PressureThresholds) -> crate::status::ThresholdsReport {
    crate::status::ThresholdsReport {
        memory_high: limits.memory_high,
        memory_low: limits.memory_low,
        io_high: limits.io_high,
        io_low: limits.io_low,
        available_low: limits.available_low,
        available_high: limits.available_high,
        hold_down_ms: limits.hold_down.as_millis() as u64,
    }
}

/// The job slots a strain-floor build lease is granted.
const STRAIN_FLOOR_SLOTS: u32 = 1;

/// One connection queues at most `maxQueued / QUEUE_SHARE_DIVISOR` requests.
const QUEUE_SHARE_DIVISOR: usize = 4;

/// What arrived on a connection, after framing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    Message(ClientMessage),
    Malformed(String),
    TooLarge(usize),
}

/// Why the transport closed a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseCause {
    Disconnected,
    OutboundOverflow,
}

/// Messages to send, connections to close after flushing, and log events.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    pub sends: Vec<(ConnectionId, ServerMessage)>,
    pub closes: Vec<ConnectionId>,
    pub events: Vec<DecisionEvent>,
}

#[derive(Debug)]
struct Session {
    identity: String,
    priority: Priority,
    /// The version this connection negotiated in its hello.
    negotiated: Version,
}

#[derive(Debug)]
struct Connection {
    peer_uid: Option<u32>,
    session: Option<Session>,
    connected_at: Instant,
    last_sent: Instant,
    /// The instant of the last inbound message, for status reporting.
    last_activity: Instant,
}

#[derive(Debug)]
struct Pending {
    record: Option<(u32, EvalKind, u64)>,
    connection: ConnectionId,
    request_id: RequestId,
    lease: LeaseRequest,
    enqueued_at: Instant,
}

#[derive(Default)]
struct BuildDemand {
    held: u32,
    waiting: u32,
}

impl BuildDemand {
    fn at_level(&self, level: u32) -> u32 {
        level.clamp(self.held, self.held.saturating_add(self.waiting))
    }
}

/// One identity's position in the snapshot, accumulated across connections.
#[derive(Debug, Default)]
struct Row {
    peer_uid: Option<u32>,
    interactive: bool,
    requested_slots: u64,
    job_slots: u32,
    eval_units: u32,
    leases_eval: usize,
    leases_build: usize,
    queued: usize,
    queued_wait_ms: u64,
    last_activity: Option<Instant>,
}

#[derive(Debug)]
struct Lease {
    record: Option<(u32, EvalKind, u64)>,
    connection: ConnectionId,
    kind: LeaseKind,
    requested: LeaseRequest,
    grant: Grant,
}

pub struct Broker {
    version: Version,
    heartbeat: Duration,
    hello_timeout: Duration,
    ledger: Ledger,
    caps: Caps,
    thresholds: PressureThresholds,
    max_slots_per_lease: u32,
    max_queued: usize,
    max_connections: usize,
    connections: BTreeMap<ConnectionId, Connection>,
    // Interleave the two FIFOs to preserve arrival order at the shared total cap.
    queue: VecDeque<Pending>,
    leases: BTreeMap<LeaseId, Lease>,
    next_lease: LeaseId,
    pressure: Option<PressureSnapshot>,
    strain: Strain,
    /// Whether the last pressure read failed, so the outage is logged once.
    unsampled: bool,
    /// When this broker started serving, for the status uptime.
    started_at: Instant,
    /// The socket path the transport serves, filled in by `serve`.
    socket_path: Option<PathBuf>,
    /// Cumulative decisions per lease kind, in bounded memory: counters
    /// only, with no per-lease history.
    cumulative_eval: KindTotals,
    cumulative_build: KindTotals,
    /// Time spent strained since start, closed per strain interval.
    strained_total: Duration,
    /// When the current strain interval started, while strained.
    strain_started: Option<Instant>,
    effects: Effects,
}

impl Broker {
    pub fn new(config: &DaemonConfig) -> Self {
        Self::with_version(config, PROTOCOL)
    }

    /// A broker speaking `version`, so tests can exercise minor negotiation.
    pub fn with_version(config: &DaemonConfig, version: Version) -> Self {
        Self::with_version_at(config, version, Instant::now())
    }

    /// A broker started at `started_at`, so tests pin the status uptime.
    pub fn with_version_at(config: &DaemonConfig, version: Version, started_at: Instant) -> Self {
        let caps = Caps::from_config(config);
        Self {
            version,
            heartbeat: config.heartbeat_interval,
            hello_timeout: config.hello_timeout,
            ledger: Ledger::new(caps),
            caps,
            thresholds: config.pressure,
            max_slots_per_lease: config.max_slots_per_lease,
            max_queued: config.max_queued,
            max_connections: config.max_connections,
            connections: BTreeMap::new(),
            queue: VecDeque::new(),
            leases: BTreeMap::new(),
            next_lease: 1,
            pressure: None,
            strain: Strain::new(config.pressure),
            unsampled: false,
            started_at,
            socket_path: None,
            cumulative_eval: KindTotals::default(),
            cumulative_build: KindTotals::default(),
            strained_total: Duration::ZERO,
            strain_started: None,
            effects: Effects::default(),
        }
    }

    /// Name the socket this broker serves, for the status snapshot.
    pub fn set_socket_path(&mut self, path: PathBuf) {
        self.socket_path = Some(path);
    }

    /// Register a new connection. Once twice `maxConnections` connections are
    /// open, the connection is refused instead: the effects close it and log
    /// why, so the transport never serves it.
    pub fn connect(&mut self, id: ConnectionId, peer_uid: Option<u32>, now: Instant) -> Effects {
        if self.connections.len() >= self.max_connections.saturating_mul(2) {
            let mut event = DecisionEvent::new(Decision::Rejected, Reason::ConnectionLimit);
            event.connection = Some(id);
            event.peer_uid = peer_uid;
            self.event(event);
            self.effects.closes.push(id);
            return self.take();
        }
        self.connections.insert(
            id,
            Connection {
                peer_uid,
                session: None,
                connected_at: now,
                last_sent: now,
                last_activity: now,
            },
        );
        self.take()
    }

    pub fn receive(&mut self, id: ConnectionId, inbound: Inbound, now: Instant) -> Effects {
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.last_activity = now;
        }
        if let Some(connection) = self.connections.get(&id) {
            let ready = connection.session.is_some();
            match inbound {
                Inbound::Message(message) => self.dispatch(id, ready, message, now),
                Inbound::Malformed(detail) => {
                    self.reject(id, RejectReason::Malformed, detail, now);
                }
                Inbound::TooLarge(length) => {
                    let message = format!("frame of {length} bytes exceeds the frame limit");
                    self.reject(id, RejectReason::FrameTooLarge, message, now);
                }
            }
        }
        self.take()
    }

    /// Remove a connection, reclaiming its leases and discarding its queued
    /// requests. Closing an unknown connection does nothing.
    pub fn close(&mut self, id: ConnectionId, cause: CloseCause, now: Instant) -> Effects {
        let reason = match cause {
            CloseCause::Disconnected => Reason::Disconnected,
            CloseCause::OutboundOverflow => Reason::OutboundOverflow,
        };
        self.remove(id, reason, now);
        self.take()
    }

    /// Send a heartbeat on every connection that has been silent for an
    /// interval, and close connections that never completed their hello.
    pub fn tick(&mut self, now: Instant) -> Effects {
        let stalled: Vec<ConnectionId> = self
            .connections
            .iter()
            .filter(|(_, connection)| {
                connection.session.is_none()
                    && now.duration_since(connection.connected_at) >= self.hello_timeout
            })
            .map(|(id, _)| *id)
            .collect();
        for id in stalled {
            let message = "no hello arrived before the hello deadline".to_owned();
            self.reject(id, RejectReason::HelloTimeout, message, now);
        }
        let due: Vec<ConnectionId> = self
            .connections
            .iter()
            .filter(|(_, connection)| {
                connection.session.is_some()
                    && now.duration_since(connection.last_sent) >= self.heartbeat
            })
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.send(id, ServerMessage::Heartbeat, now);
        }
        self.take()
    }

    /// Notify every connection, then close them all and drop all lease state.
    pub fn shutdown(&mut self, now: Instant) -> Effects {
        let ids: Vec<ConnectionId> = self.connections.keys().copied().collect();
        for id in &ids {
            let goodbye = ServerMessage::Goodbye {
                reason: GoodbyeReason::Shutdown,
            };
            self.send(*id, goodbye, now);
            self.effects.closes.push(*id);
        }
        self.connections.clear();
        self.queue.clear();
        self.leases.clear();
        self.ledger.clear();
        self.event(DecisionEvent::new(Decision::Shutdown, Reason::Signal));
        self.take()
    }

    /// Fold in a pressure sample. Each strain transition is logged with the
    /// sample that caused it, and relief admits whatever now fits.
    pub fn observe(&mut self, sample: Sample, now: Instant) -> Effects {
        self.unsampled = false;
        let change = self.strain.observe(sample, now);
        self.pressure = Some(PressureSnapshot {
            memory_some_avg10: sample.memory_some_avg10,
            io_full_avg60: sample.io_full_avg60,
            mem_available_percent: sample.mem_available_percent,
            strained: self.strain.strained(),
        });
        if let Some(strained) = change {
            if strained {
                self.strain_started = Some(now);
            } else if let Some(started) = self.strain_started.take() {
                self.strained_total += now.saturating_duration_since(started);
            }
            let decision = if strained {
                Decision::Strained
            } else {
                Decision::Relieved
            };
            let mut event = DecisionEvent::new(decision, Reason::Pressure);
            event.pressure = self.pressure;
            self.event(event);
            self.drain(now);
        }
        self.take()
    }

    /// Pressure could not be read. The first failed read of an outage is
    /// logged, and a strain ends at once, since pressure that cannot be
    /// observed must not hold admission back forever.
    pub fn unsampled(&mut self, now: Instant) -> Effects {
        if !std::mem::replace(&mut self.unsampled, true) {
            let mut event = DecisionEvent::new(Decision::Unsampled, Reason::PressureUnavailable);
            event.pressure = self.pressure;
            self.event(event);
        }
        if self.strain.clear() {
            if let Some(pressure) = &mut self.pressure {
                pressure.strained = false;
            }
            if let Some(started) = self.strain_started.take() {
                self.strained_total += now.saturating_duration_since(started);
            }
            let mut event = DecisionEvent::new(Decision::Relieved, Reason::PressureUnavailable);
            event.pressure = self.pressure;
            self.event(event);
            self.drain(now);
        }
        self.take()
    }

    pub fn strained(&self) -> bool {
        self.strain.strained()
    }

    pub fn lease_count(&self) -> usize {
        self.leases.len()
    }

    /// Granted build job slots and eval units, as the caps count them.
    pub fn held_units(&self) -> (u32, u32) {
        (self.ledger.build_jobs(), self.ledger.eval_units())
    }

    pub fn queued_count(&self) -> usize {
        self.queue.len()
    }

    /// The read-only snapshot of the live machine state, answering `Status`.
    /// It admits, reclaims and modifies nothing.
    pub fn snapshot(&self, now: Instant) -> Snapshot {
        let mut rows: BTreeMap<String, Row> = BTreeMap::new();
        for connection in self.connections.values() {
            let Some(session) = &connection.session else {
                continue;
            };
            let row = rows.entry(session.identity.clone()).or_default();
            if let Some(uid) = connection.peer_uid {
                row.peer_uid = Some(row.peer_uid.map_or(uid, |previous| previous.min(uid)));
            }
            row.interactive |= matches!(session.priority, Priority::Interactive);
            row.last_activity = Some(
                row.last_activity
                    .map_or(connection.last_activity, |previous| {
                        previous.max(connection.last_activity)
                    }),
            );
        }
        for lease in self.leases.values() {
            let Some(row) = self
                .identity(lease.connection)
                .and_then(|id| rows.get_mut(id))
            else {
                continue;
            };
            if let LeaseRequest::Build { slots } = lease.requested {
                row.requested_slots += u64::from(slots);
            }
            match &lease.grant {
                Grant::Build { slots } => row.job_slots += *slots,
                Grant::Eval { units } => row.eval_units += *units,
            }
            match lease.kind {
                LeaseKind::Eval => row.leases_eval += 1,
                LeaseKind::Build => row.leases_build += 1,
            }
        }
        let mut queued_build = 0;
        let mut queue_wait_ms = 0_u64;
        for pending in &self.queue {
            let waited = now.saturating_duration_since(pending.enqueued_at);
            queue_wait_ms = queue_wait_ms.max(waited.as_millis() as u64);
            if let Some(row) = self
                .identity(pending.connection)
                .and_then(|id| rows.get_mut(id))
            {
                if let LeaseRequest::Build { slots } = pending.lease {
                    queued_build += 1;
                    row.requested_slots += u64::from(slots);
                }
                row.queued += 1;
                row.queued_wait_ms = row.queued_wait_ms.max(waited.as_millis() as u64);
            }
        }
        let checks: Vec<CheckRow> = rows
            .into_iter()
            .map(|(identity, row)| CheckRow {
                identity,
                peer_uid: row.peer_uid,
                priority: if row.interactive {
                    Priority::Interactive
                } else {
                    Priority::Normal
                },
                requested_slots: Some(row.requested_slots),
                job_slots: row.job_slots,
                eval_units: row.eval_units,
                leases_eval: row.leases_eval,
                leases_build: row.leases_build,
                queued: row.queued,
                queued_wait_ms: row.queued_wait_ms,
                last_activity_ms: row.last_activity.map_or(0, |last_activity| {
                    now.saturating_duration_since(last_activity).as_millis() as u64
                }),
            })
            .collect();
        let (leases_eval, leases_build) =
            self.leases
                .values()
                .fold((0, 0), |(eval, build), lease| match lease.kind {
                    LeaseKind::Eval => (eval + 1, build),
                    LeaseKind::Build => (eval, build + 1),
                });
        Snapshot {
            daemon: DaemonState {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: self.version,
                socket_path: self.socket_path.clone(),
                uptime_ms: now.saturating_duration_since(self.started_at).as_millis() as u64,
                caps: CapsReport {
                    build_jobs: self.caps.max_build_jobs,
                    eval_units: self.caps.max_eval_units,
                    total_leases: self.caps.max_total,
                    planner_eval_weight: self.caps.planner_eval_weight,
                    queued_requests: self.max_queued,
                    connections: self.max_connections,
                },
                cumulative: Cumulative {
                    eval: self.cumulative_eval,
                    build: self.cumulative_build,
                },
            },
            pressure: PressureState {
                memory_some_avg10: self.pressure.map(|pressure| pressure.memory_some_avg10),
                io_full_avg60: self.pressure.map(|pressure| pressure.io_full_avg60),
                mem_available_percent: self.pressure.map(|pressure| pressure.mem_available_percent),
                strained: self.strain.strained(),
                strained_ms: self.strained_since(now).as_millis() as u64,
                thresholds: thresholds_of(&self.thresholds),
            },
            checks,
            totals: Totals {
                build_jobs_held: self.ledger.build_jobs(),
                build_jobs_cap: self.caps.max_build_jobs,
                eval_units_held: self.ledger.eval_units(),
                eval_units_cap: self.caps.max_eval_units,
                leases_eval,
                leases_build,
                leases_held: self.leases.len(),
                leases_cap: self.caps.max_total,
                queue_depth: self.queue.len(),
                queued_eval: Some(self.queue.len() - queued_build),
                queued_build: Some(queued_build),
                queue_wait_ms,
                connections: self.connections.len(),
            },
        }
    }

    /// Time spent strained since start, including the open strain interval.
    fn strained_since(&self, now: Instant) -> Duration {
        let open = self.strain_started.map_or(Duration::ZERO, |started| {
            now.saturating_duration_since(started)
        });
        self.strained_total + open
    }

    fn dispatch(&mut self, id: ConnectionId, ready: bool, message: ClientMessage, now: Instant) {
        match (ready, message) {
            (
                false,
                ClientMessage::Hello {
                    version,
                    identity,
                    priority,
                },
            ) => self.hello(id, version, identity, priority.unwrap_or_default(), now),
            (
                true,
                ClientMessage::Acquire {
                    request_id,
                    lease,
                    record_key,
                    ..
                },
            ) => self.acquire(id, request_id, lease, record_key, now),
            (true, ClientMessage::Release { lease_id }) => self.release(id, lease_id, now),
            (true, ClientMessage::Status) => self.status(id, now),
            (false, _) => self.protocol_error(id, "the first message must be a hello", now),
            (true, ClientMessage::Hello { .. }) => {
                self.protocol_error(id, "the connection already completed its hello", now);
            }
        }
    }

    fn hello(
        &mut self,
        id: ConnectionId,
        version: Version,
        identity: String,
        priority: Priority,
        now: Instant,
    ) {
        if identity.len() > MAX_IDENTITY_BYTES {
            let message = format!("the identity exceeds {MAX_IDENTITY_BYTES} bytes");
            return self.reject(id, RejectReason::IdentityTooLong, message, now);
        }
        let negotiated = match negotiate(self.version, version) {
            Ok(negotiated) => negotiated,
            Err(mismatch) => {
                return self.reject(id, RejectReason::Version, mismatch.message(), now);
            }
        };
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.session = Some(Session {
                identity,
                priority,
                negotiated,
            });
        }
        let welcome = ServerMessage::Welcome {
            version: negotiated,
            lease_kinds: vec![LeaseKind::Eval, LeaseKind::Build],
            heartbeat_interval_ms: self.heartbeat.as_millis() as u64,
        };
        self.send(id, welcome, now);
    }

    fn acquire(
        &mut self,
        id: ConnectionId,
        request_id: RequestId,
        lease: LeaseRequest,
        record_key: Option<u64>,
        now: Instant,
    ) {
        if matches!(lease, LeaseRequest::Build { slots: 0 }) {
            return self.protocol_error(id, "a build lease needs at least one job slot", now);
        }
        // Only queued requests are in flight: an answered request id may be reused.
        let duplicate = self
            .queue
            .iter()
            .any(|pending| pending.connection == id && pending.request_id == request_id);
        if duplicate {
            return self.protocol_error(id, "the request identifier is already in flight", now);
        }
        let record = record_key.and_then(|key| {
            let connection = &self.connections[&id];
            let LeaseRequest::Eval {
                eval: eval @ (EvalKind::Catalog | EvalKind::Planner),
            } = lease
            else {
                return None;
            };
            let uid = connection.peer_uid?;
            (connection.session.as_ref()?.negotiated.minor >= RECORD_MINOR)
                .then_some((uid, eval, key))
        });
        let pending = Pending {
            record,
            connection: id,
            request_id,
            lease,
            enqueued_at: now,
        };
        // Under strain only the strain floor admits, ahead of requests that wait
        // for relief.
        let allowed = self.pressure_allows(id);
        let first = allowed
            && !self.record_busy(&pending)
            && !self.queue.iter().any(|queued| {
                queued.lease.kind() == lease.kind()
                    && self.pressure_allows(queued.connection)
                    && !self.record_busy(queued)
            });
        if self.beyond_connection_bound(id) {
            self.busy(pending, BusyReason::ConnectionLimit, now);
        } else if let Some(grant) = first.then(|| self.offer(&pending)).flatten() {
            self.admit(pending, grant, now);
        } else if self.queue.len() >= self.max_queued || self.queue_share_used(id) {
            self.busy(pending, BusyReason::QueueFull, now);
        } else {
            let reason = if allowed {
                Reason::CapacityExhausted
            } else {
                Reason::Pressure
            };
            let event = self.request_event(Decision::Queued, reason, &pending);
            self.event(event);
            self.count_for(pending.lease.kind()).queued += 1;
            self.queue.push_back(pending);
            if allowed && !first {
                self.drain(now);
            }
        }
    }

    /// Answer one `Status` request with the snapshot, or refuse it on a
    /// connection that negotiated below [`STATUS_MINOR`]. The refusal is
    /// read-only like the answer: it reclaims no lease and changes no
    /// admission state, because status never does.
    fn status(&mut self, id: ConnectionId, now: Instant) {
        let minor = self
            .connections
            .get(&id)
            .and_then(|connection| connection.session.as_ref())
            .map(|session| session.negotiated.minor);
        if minor.is_some_and(|minor| minor < STATUS_MINOR) {
            let message =
                "the snapshot request needs protocol minor version 1 or higher".to_owned();
            self.event(self.connection_event(Decision::Rejected, Reason::Protocol, id));
            self.send(
                id,
                ServerMessage::Reject {
                    reason: RejectReason::Protocol,
                    message,
                },
                now,
            );
            return;
        }
        let snapshot = self.snapshot(now);
        self.send(id, ServerMessage::Snapshot(Box::new(snapshot)), now);
    }

    /// The mutable cumulative counters of one lease kind.
    fn count_for(&mut self, kind: LeaseKind) -> &mut KindTotals {
        match kind {
            LeaseKind::Eval => &mut self.cumulative_eval,
            LeaseKind::Build => &mut self.cumulative_build,
        }
    }

    fn release(&mut self, id: ConnectionId, lease_id: LeaseId, now: Instant) {
        let owned = self
            .leases
            .get(&lease_id)
            .is_some_and(|lease| lease.connection == id);
        if !owned {
            return self.protocol_error(id, "the lease is not held on this connection", now);
        }
        self.end_lease(lease_id, Decision::Released, Reason::ClientRelease);
        self.drain(now);
    }

    /// Whether `id` already queues its share of `maxQueued`: a quarter, at
    /// least one, so a single client cannot fill the queue for every other.
    fn queue_share_used(&self, id: ConnectionId) -> bool {
        let share = (self.max_queued / QUEUE_SHARE_DIVISOR).max(1);
        let queued = self
            .queue
            .iter()
            .filter(|pending| pending.connection == id)
            .count();
        queued >= share
    }

    /// Whether `id` is newer than the oldest `maxConnections` connections.
    fn beyond_connection_bound(&self, id: ConnectionId) -> bool {
        self.connections
            .keys()
            .position(|candidate| *candidate == id)
            .is_some_and(|rank| rank >= self.max_connections)
    }

    /// Admit queued requests in arrival order while they fit. Under strain only
    /// strain-floor requests are eligible; the rest keep their place.
    fn drain(&mut self, now: Instant) {
        let mut eval_blocked = false;
        let mut index = 0;
        while let Some(pending) = self.queue.get(index) {
            let kind = pending.lease.kind();
            if (eval_blocked && kind == LeaseKind::Eval)
                || !self.pressure_allows(pending.connection)
                || self.record_busy(pending)
            {
                index += 1;
                continue;
            }
            if let Some(grant) = self.offer(pending) {
                let pending = self.queue.remove(index).expect("queued request");
                self.admit(pending, grant, now);
            } else {
                // Skip checks already at their share.
                eval_blocked |= kind == LeaseKind::Eval;
                index += 1;
            }
        }
    }

    // A duplicate waits without taking capacity or blocking a different record.
    fn record_busy(&self, pending: &Pending) -> bool {
        pending.record.is_some()
            && self
                .leases
                .values()
                .any(|lease| lease.record == pending.record)
    }

    fn offer(&self, pending: &Pending) -> Option<Grant> {
        let grant = self.ledger.offer(&pending.lease)?;
        let Grant::Build { slots } = grant else {
            return Some(grant);
        };
        let limit = if self.strain.strained() {
            STRAIN_FLOOR_SLOTS
        } else {
            self.build_share(pending).min(self.max_slots_per_lease)
        };
        (limit > 0).then_some(Grant::Build {
            slots: slots.min(limit),
        })
    }

    fn build_share(&self, requester: &Pending) -> u32 {
        let key = |id| (self.connections[&id].peer_uid, self.identity(id));
        let check = key(requester.connection);
        let mut demand = BTreeMap::<_, BuildDemand>::new();
        for lease in self.leases.values() {
            if let Some(slots) = lease.grant.slots() {
                demand.entry(key(lease.connection)).or_default().held += slots;
            }
        }
        // An immediate offer has not entered the queue yet.
        for pending in self
            .queue
            .iter()
            .filter(|p| !std::ptr::eq(*p, requester))
            .chain([requester])
        {
            if let LeaseRequest::Build { slots } = pending.lease {
                let row = demand.entry(key(pending.connection)).or_default();
                row.waiting = row
                    .waiting
                    .saturating_add(slots.min(self.max_slots_per_lease));
            }
        }
        let capacity = self.caps.max_build_jobs;
        let used = |level| {
            demand
                .values()
                .map(|row| u64::from(row.at_level(level)))
                .sum::<u64>()
        };
        // Find the highest common level that fits without shrinking grants.
        let (mut low, mut high) = (0, capacity);
        while low < high {
            let level = low + (high - low).div_ceil(2);
            if used(level) <= u64::from(capacity) {
                low = level;
            } else {
                high = level - 1;
            }
        }
        // Give checks already at the common level a turn at the remainder.
        // Otherwise an early renewal can reclaim the same extra slot forever.
        let waiting_at_level = demand
            .values()
            .filter(|row| row.held == low && row.waiting > 0)
            .count() as u64;
        let remainder = u64::from(capacity) - used(low);
        let extra = u32::from(
            remainder > waiting_at_level || (remainder > 0 && demand[&check].held == low),
        );
        low.saturating_add(extra)
            .saturating_sub(demand[&check].held)
    }

    /// Whether pressure lets `connection` take another lease: always while
    /// unstrained, and under strain only while its identity holds none.
    fn pressure_allows(&self, connection: ConnectionId) -> bool {
        if !self.strain.strained() {
            return true;
        }
        let identity = self.identity(connection);
        !self
            .leases
            .values()
            .any(|lease| self.identity(lease.connection) == identity)
    }

    fn identity(&self, connection: ConnectionId) -> Option<&str> {
        let session = self.connections.get(&connection)?.session.as_ref()?;
        Some(session.identity.as_str())
    }

    fn admit(&mut self, pending: Pending, grant: Grant, now: Instant) {
        let lease_id = self.next_lease;
        self.next_lease += 1;
        self.count_for(pending.lease.kind()).admitted += 1;
        self.ledger.take(grant);
        self.leases.insert(
            lease_id,
            Lease {
                record: pending.record,
                connection: pending.connection,
                kind: pending.lease.kind(),
                requested: pending.lease,
                grant,
            },
        );
        let slots = grant.slots();
        let mut event = self.request_event(Decision::Admitted, Reason::Capacity, &pending);
        event.lease_id = Some(lease_id);
        set_grant(&mut event, grant);
        self.event(event);
        let admitted = ServerMessage::Admitted {
            request_id: pending.request_id,
            lease_id,
            slots,
        };
        self.send(pending.connection, admitted, now);
    }

    fn busy(&mut self, pending: Pending, reason: BusyReason, now: Instant) {
        let logged = match reason {
            BusyReason::QueueFull => Reason::QueueFull,
            BusyReason::ConnectionLimit => Reason::ConnectionLimit,
        };
        let event = self.request_event(Decision::Busy, logged, &pending);
        self.event(event);
        let busy = ServerMessage::Busy {
            request_id: pending.request_id,
            reason,
        };
        self.send(pending.connection, busy, now);
    }

    fn protocol_error(&mut self, id: ConnectionId, message: &str, now: Instant) {
        self.reject(id, RejectReason::Protocol, message.to_owned(), now);
    }

    /// Send a rejection, then close the connection and reclaim what it held.
    fn reject(&mut self, id: ConnectionId, reason: RejectReason, message: String, now: Instant) {
        let event = self.connection_event(Decision::Rejected, reject_reason(reason), id);
        self.event(event);
        self.send(id, ServerMessage::Reject { reason, message }, now);
        self.remove(id, reject_reason(reason), now);
    }

    fn remove(&mut self, id: ConnectionId, reason: Reason, now: Instant) {
        if !self.connections.contains_key(&id) {
            return;
        }
        let held: Vec<LeaseId> = self
            .leases
            .iter()
            .filter(|(_, lease)| lease.connection == id)
            .map(|(lease_id, _)| *lease_id)
            .collect();
        for lease_id in held {
            self.end_lease(lease_id, Decision::Reclaimed, reason);
        }
        let (discarded, kept): (Vec<Pending>, Vec<Pending>) = self
            .queue
            .drain(..)
            .partition(|pending| pending.connection == id);
        self.queue = kept.into();
        for pending in &discarded {
            let event = self.request_event(Decision::Discarded, reason, pending);
            self.event(event);
        }
        self.effects.closes.push(id);
        self.connections.remove(&id);
        self.drain(now);
    }

    fn end_lease(&mut self, lease_id: LeaseId, decision: Decision, reason: Reason) {
        let lease = self.leases.remove(&lease_id).expect("lease present");
        self.ledger.give_back(lease.grant);
        match decision {
            Decision::Released => self.count_for(lease.kind).released += 1,
            Decision::Reclaimed => self.count_for(lease.kind).reclaimed += 1,
            _ => {}
        }
        let mut event = self.connection_event(decision, reason, lease.connection);
        event.lease_kind = Some(lease.kind);
        event.lease_id = Some(lease_id);
        set_grant(&mut event, lease.grant);
        self.event(event);
    }

    fn send(&mut self, id: ConnectionId, message: ServerMessage, now: Instant) {
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.last_sent = now;
            self.effects.sends.push((id, message));
        }
    }

    fn connection_event(
        &self,
        decision: Decision,
        reason: Reason,
        id: ConnectionId,
    ) -> DecisionEvent {
        let mut event = DecisionEvent::new(decision, reason);
        event.connection = Some(id);
        event.pressure = self.pressure;
        if let Some(connection) = self.connections.get(&id) {
            event.peer_uid = connection.peer_uid;
            if let Some(session) = &connection.session {
                event.identity = Some(session.identity.clone());
                event.priority = Some(session.priority);
            }
        }
        event
    }

    fn request_event(
        &self,
        decision: Decision,
        reason: Reason,
        pending: &Pending,
    ) -> DecisionEvent {
        let mut event = self.connection_event(decision, reason, pending.connection);
        event.lease_kind = Some(pending.lease.kind());
        event.request_id = Some(pending.request_id);
        event
    }

    fn event(&mut self, event: DecisionEvent) {
        self.effects.events.push(event);
    }

    fn take(&mut self) -> Effects {
        std::mem::take(&mut self.effects)
    }
}

fn set_grant(event: &mut DecisionEvent, grant: Grant) {
    match grant {
        Grant::Eval { units } => event.units = Some(units),
        Grant::Build { slots } => event.slots = Some(slots),
    }
}

fn reject_reason(reason: RejectReason) -> Reason {
    match reason {
        RejectReason::Version => Reason::Version,
        RejectReason::Malformed => Reason::Malformed,
        RejectReason::FrameTooLarge => Reason::FrameTooLarge,
        RejectReason::Protocol => Reason::Protocol,
        RejectReason::HelloTimeout => Reason::HelloTimeout,
        RejectReason::IdentityTooLong => Reason::IdentityTooLong,
    }
}

#[cfg(test)]
mod tests;
