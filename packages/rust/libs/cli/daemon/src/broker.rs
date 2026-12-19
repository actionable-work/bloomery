//! The admission core: connections, leases and the waiting queue.
//!
//! The broker performs no I/O and reads no clock. The transport feeds it
//! connection events with the current instant and carries out the returned
//! [`Effects`], which keeps every decision testable with a fake clock. Lease
//! state lives only in this value, so a restarted daemon starts empty.

use crate::config::DaemonConfig;
use crate::leases::{Caps, Grant, Ledger};
use crate::log::{ConnectionId, Decision, DecisionEvent, PressureSnapshot, Reason};
use crate::pressure::{Sample, Strain};
use crate::protocol::{
    BusyReason, ClientMessage, GoodbyeReason, LeaseId, LeaseKind, LeaseRequest, MAX_IDENTITY_BYTES,
    PROTOCOL, Priority, RejectReason, RequestId, ServerMessage, Version, negotiate,
};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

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
}

#[derive(Debug)]
struct Connection {
    peer_uid: Option<u32>,
    session: Option<Session>,
    connected_at: Instant,
    last_sent: Instant,
}

#[derive(Debug)]
struct Pending {
    connection: ConnectionId,
    request_id: RequestId,
    lease: LeaseRequest,
}

#[derive(Debug)]
struct Lease {
    connection: ConnectionId,
    kind: LeaseKind,
    grant: Grant,
}

pub struct Broker {
    version: Version,
    heartbeat: Duration,
    hello_timeout: Duration,
    ledger: Ledger,
    max_queued: usize,
    max_connections: usize,
    connections: BTreeMap<ConnectionId, Connection>,
    queue: VecDeque<Pending>,
    leases: BTreeMap<LeaseId, Lease>,
    next_lease: LeaseId,
    pressure: Option<PressureSnapshot>,
    strain: Strain,
    /// Whether the last pressure read failed, so the outage is logged once.
    unsampled: bool,
    effects: Effects,
}

impl Broker {
    pub fn new(config: &DaemonConfig) -> Self {
        Self::with_version(config, PROTOCOL)
    }

    /// A broker speaking `version`, so tests can exercise minor negotiation.
    pub fn with_version(config: &DaemonConfig, version: Version) -> Self {
        Self {
            version,
            heartbeat: config.heartbeat_interval,
            hello_timeout: config.hello_timeout,
            ledger: Ledger::new(Caps::from_config(config)),
            max_queued: config.max_queued,
            max_connections: config.max_connections,
            connections: BTreeMap::new(),
            queue: VecDeque::new(),
            leases: BTreeMap::new(),
            next_lease: 1,
            pressure: None,
            strain: Strain::new(config.pressure),
            unsampled: false,
            effects: Effects::default(),
        }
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
            },
        );
        self.take()
    }

    pub fn receive(&mut self, id: ConnectionId, inbound: Inbound, now: Instant) -> Effects {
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
                    request_id, lease, ..
                },
            ) => self.acquire(id, request_id, lease, now),
            (true, ClientMessage::Release { lease_id }) => self.release(id, lease_id, now),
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
            connection.session = Some(Session { identity, priority });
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
        let pending = Pending {
            connection: id,
            request_id,
            lease,
        };
        // Under strain only the strain floor admits, ahead of requests that wait
        // for relief.
        let allowed = self.pressure_allows(id);
        let first = allowed && (self.queue.is_empty() || self.strain.strained());
        if self.beyond_connection_bound(id) {
            self.busy(pending, BusyReason::ConnectionLimit, now);
        } else if let Some(grant) = first.then(|| self.offer(&lease)).flatten() {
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
            self.queue.push_back(pending);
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
        let mut index = 0;
        while let Some(pending) = self.queue.get(index) {
            if !self.pressure_allows(pending.connection) {
                index += 1;
                continue;
            }
            let Some(grant) = self.offer(&pending.lease) else {
                break;
            };
            let pending = self.queue.remove(index).expect("queued request");
            self.admit(pending, grant, now);
        }
    }

    /// The grant `lease` would receive now. Under strain only floor requests
    /// are admitted, and a floor build gets a single job slot, the least that
    /// keeps its check moving.
    fn offer(&self, lease: &LeaseRequest) -> Option<Grant> {
        match lease {
            LeaseRequest::Build { slots } if self.strain.strained() => {
                let floor = LeaseRequest::Build {
                    slots: (*slots).min(STRAIN_FLOOR_SLOTS),
                };
                self.ledger.offer(&floor)
            }
            _ => self.ledger.offer(lease),
        }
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
        self.ledger.take(grant);
        self.leases.insert(
            lease_id,
            Lease {
                connection: pending.connection,
                kind: pending.lease.kind(),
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
