//! Structured decision events and the sinks that record them.

use crate::protocol::{LeaseId, LeaseKind, Priority, RequestId};
use serde::Serialize;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};

/// Daemon-assigned identifier of one client connection.
pub type ConnectionId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Admitted,
    Queued,
    Busy,
    Released,
    Reclaimed,
    Discarded,
    Rejected,
    Shutdown,
    /// Pressure crossed into the strained state.
    Strained,
    /// Pressure stayed clear for the hold-down window, or became unreadable.
    Relieved,
    /// Pressure could not be read; logged once per outage.
    Unsampled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// The request fit the free capacity.
    Capacity,
    /// The request waits for capacity to free.
    CapacityExhausted,
    QueueFull,
    ConnectionLimit,
    ClientRelease,
    Disconnected,
    OutboundOverflow,
    Version,
    Malformed,
    FrameTooLarge,
    Protocol,
    HelloTimeout,
    IdentityTooLong,
    Signal,
    /// Pressure: a strain transition, or a request waiting for relief.
    Pressure,
    /// The pressure files could not be read.
    PressureUnavailable,
}

/// The pressure sample a decision was made under. The pressure gate fills it;
/// until a sampler runs, decisions carry none.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressureSnapshot {
    pub memory_some_avg10: f64,
    pub io_full_avg60: f64,
    pub mem_available_percent: f64,
    pub strained: bool,
}

/// One admission decision, serialized as a single JSON log line.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionEvent {
    pub decision: Decision,
    pub reason: Reason,
    pub connection: Option<ConnectionId>,
    pub identity: Option<String>,
    pub priority: Option<Priority>,
    pub peer_uid: Option<u32>,
    pub lease_kind: Option<LeaseKind>,
    pub request_id: Option<RequestId>,
    pub lease_id: Option<LeaseId>,
    pub slots: Option<u32>,
    pub units: Option<u32>,
    pub pressure: Option<PressureSnapshot>,
}

impl DecisionEvent {
    pub fn new(decision: Decision, reason: Reason) -> Self {
        Self {
            decision,
            reason,
            connection: None,
            identity: None,
            priority: None,
            peer_uid: None,
            lease_kind: None,
            request_id: None,
            lease_id: None,
            slots: None,
            units: None,
            pressure: None,
        }
    }
}

pub trait DecisionLog: Send {
    fn record(&mut self, event: &DecisionEvent);
}

/// Writes one JSON object per line, for journald or a log file.
pub struct JsonLines<W> {
    writer: W,
}

impl<W: Write + Send> JsonLines<W> {
    pub fn new(writer: W) -> Self {
        Self { writer }
    }
}

impl<W: Write + Send> DecisionLog for JsonLines<W> {
    fn record(&mut self, event: &DecisionEvent) {
        let mut line = serde_json::to_vec(event).expect("decision events serialize");
        line.push(b'\n');
        // A log write failure must never stop admission.
        let _ = self.writer.write_all(&line);
        let _ = self.writer.flush();
    }
}

/// Keeps events in memory so callers can inspect them, and wakes callers that
/// wait for an event instead of polling for it.
#[derive(Clone, Default)]
pub struct Recording {
    events: Arc<(Mutex<Vec<DecisionEvent>>, Condvar)>,
}

impl Recording {
    pub fn events(&self) -> Vec<DecisionEvent> {
        self.events.0.lock().expect("recording lock").clone()
    }

    /// Block until `found` yields a value for the events recorded so far,
    /// re-checking after every new event.
    pub fn await_events<T>(&self, mut found: impl FnMut(&[DecisionEvent]) -> Option<T>) -> T {
        let (events, recorded) = &*self.events;
        let mut events = events.lock().expect("recording lock");
        loop {
            if let Some(value) = found(&events) {
                return value;
            }
            events = recorded.wait(events).expect("recording lock");
        }
    }
}

impl DecisionLog for Recording {
    fn record(&mut self, event: &DecisionEvent) {
        let (events, recorded) = &*self.events;
        events.lock().expect("recording lock").push(event.clone());
        recorded.notify_all();
    }
}
