//! Unix socket transport around the [`Broker`].
//!
//! Each connection has a reader thread that frames inbound messages into the
//! broker and a writer thread that drains a bounded outbound buffer. The main
//! loop accepts connections, sends due heartbeats and watches for shutdown.

use crate::broker::{Broker, CloseCause, Effects, Inbound};
use crate::config::DaemonConfig;
use crate::log::{ConnectionId, DecisionEvent, DecisionLog};
use crate::os;
use crate::pressure::{PressureSource, Reading};
use crate::protocol::{ReadError, decode, encode, read_frame};
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::net::Shutdown as SocketShutdown;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often the main loop polls for connections, heartbeats and shutdown.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// How long shutdown waits for goodbyes to flush before closing sockets.
const FLUSH_DEADLINE: Duration = Duration::from_secs(2);

/// A bound listening socket that removes its path when dropped.
pub struct Listener {
    socket: UnixListener,
    path: PathBuf,
}

#[derive(Debug)]
pub enum BindError {
    /// Another daemon already answers on the path.
    InUse(PathBuf),
    /// The path exists and is not a socket owned by this user.
    Occupied(PathBuf),
    Io {
        path: PathBuf,
        error: io::Error,
    },
}

impl fmt::Display for BindError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InUse(path) => write!(
                formatter,
                "a daemon is already serving on {}",
                path.display()
            ),
            Self::Occupied(path) => write!(
                formatter,
                "{} exists and is not a socket owned by this user",
                path.display()
            ),
            Self::Io { path, error } => {
                write!(formatter, "cannot bind {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for BindError {}

impl Listener {
    /// Bind `path`, replacing a stale socket only when this user owns it.
    pub fn bind(path: &Path) -> Result<Self, BindError> {
        let io_error = |error| BindError::Io {
            path: path.to_path_buf(),
            error,
        };
        if let Ok(metadata) = std::fs::symlink_metadata(path) {
            if !metadata.file_type().is_socket() || metadata.uid() != os::current_uid() {
                return Err(BindError::Occupied(path.to_path_buf()));
            }
            if UnixStream::connect(path).is_ok() {
                return Err(BindError::InUse(path.to_path_buf()));
            }
            std::fs::remove_file(path).map_err(io_error)?;
        }
        let socket = bind_private(path).map_err(io_error)?;
        Ok(Self {
            socket,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Bind under a temporary name, restrict it to the owner, then move it into
/// place, so no other user can connect before the permissions apply. Wider
/// group access comes from the socket unit that owns the path.
fn bind_private(path: &Path) -> io::Result<UnixListener> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let staging = path.with_file_name(format!(".{name}.bind"));
    let _ = std::fs::remove_file(&staging);
    let socket = UnixListener::bind(&staging)?;
    let placed = std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&staging, path));
    if let Err(error) = placed {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    Ok(socket)
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Requests a graceful stop, from a caller or from SIGTERM and SIGINT.
#[derive(Clone, Default)]
pub struct Shutdown {
    requested: Arc<AtomicBool>,
    signals: bool,
}

impl Shutdown {
    pub fn new() -> Self {
        Self::default()
    }

    /// A handle that also observes SIGTERM and SIGINT.
    pub fn on_signals() -> Self {
        os::install_termination_handlers();
        Self {
            requested: Arc::default(),
            signals: true,
        }
    }

    pub fn request(&self) {
        self.requested.store(true, Ordering::SeqCst);
    }

    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst) || (self.signals && os::termination_requested())
    }
}

/// Serve admission on `listener` until `shutdown` is requested, then notify
/// every client, close the listener and remove its socket path. `pressure` is
/// sampled every `pressure.sampleIntervalMs`.
pub fn serve(
    listener: Listener,
    config: &DaemonConfig,
    shutdown: &Shutdown,
    log: Box<dyn DecisionLog>,
    mut pressure: Box<dyn PressureSource>,
) -> io::Result<()> {
    listener.socket.set_nonblocking(true)?;
    let hub = Arc::new(Hub {
        state: Mutex::new(State {
            broker: Broker::new(config),
            outboxes: HashMap::new(),
        }),
        log: Mutex::new(log),
        outbound_limit: config.outbound_buffer_bytes,
        writers: AtomicUsize::new(0),
    });
    let mut next_id: ConnectionId = 1;
    let mut next_sample = Instant::now();
    while !shutdown.is_requested() {
        if Instant::now() >= next_sample {
            next_sample = Instant::now() + config.sample_interval;
            match pressure.sample() {
                Reading::Sample(sample) => {
                    hub.with_state(|state, now| state.broker.observe(sample, now));
                }
                Reading::Unavailable => hub.with_state(|state, now| state.broker.unsampled(now)),
                Reading::Off => {}
            }
        }
        let accepted = match listener.socket.accept() {
            Ok((stream, _)) => {
                // A connection that cannot be set up is dropped; the rest keep running.
                let _ = hub.open(next_id, stream);
                next_id += 1;
                true
            }
            // No pending connection, or a transient failure such as descriptor
            // exhaustion, which must not stop the daemon.
            Err(_) => false,
        };
        hub.with_state(|state, now| state.broker.tick(now));
        if !accepted {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
    let outboxes: Vec<Arc<Outbox>> = hub.lock().outboxes.values().cloned().collect();
    hub.with_state(|state, now| state.broker.shutdown(now));
    drop(listener);
    hub.await_writers(&outboxes);
    Ok(())
}

struct Hub {
    state: Mutex<State>,
    /// Written only after the state lock is released, so a slow log never
    /// stalls admission.
    log: Mutex<Box<dyn DecisionLog>>,
    outbound_limit: usize,
    writers: AtomicUsize,
}

struct State {
    broker: Broker,
    outboxes: HashMap<ConnectionId, Arc<Outbox>>,
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Run one broker step and carry out its effects under the state lock,
    /// then record its decisions after releasing the lock.
    fn with_state(&self, step: impl FnOnce(&mut State, Instant) -> Effects) {
        let events = {
            let mut state = self.lock();
            let now = Instant::now();
            let effects = step(&mut state, now);
            state.apply(effects, now)
        };
        let mut log = self
            .log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for event in &events {
            log.record(event);
        }
    }

    fn open(self: &Arc<Self>, id: ConnectionId, stream: UnixStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        let writer_stream = stream.try_clone()?;
        let outbox = Arc::new(Outbox::new(stream.try_clone()?, self.outbound_limit));
        let peer_uid = os::peer_uid(&stream);
        let mut refused = false;
        self.with_state(|state, now| {
            let effects = state.broker.connect(id, peer_uid, now);
            refused = effects.closes.contains(&id);
            if !refused {
                state.outboxes.insert(id, Arc::clone(&outbox));
            }
            effects
        });
        if refused {
            // Dropping the streams closes the connection; no thread serves it.
            return Ok(());
        }
        let spawned = self
            .spawn_writer(Arc::clone(&outbox), writer_stream)
            .and_then(|()| {
                let hub = Arc::clone(self);
                std::thread::Builder::new()
                    .spawn(move || hub.read_loop(id, stream))
                    .map(drop)
            });
        if spawned.is_err() {
            outbox.abort();
            self.with_state(|state, now| state.broker.close(id, CloseCause::Disconnected, now));
        }
        spawned
    }

    fn spawn_writer(self: &Arc<Self>, outbox: Arc<Outbox>, stream: UnixStream) -> io::Result<()> {
        self.writers.fetch_add(1, Ordering::SeqCst);
        let hub = Arc::clone(self);
        let spawned = std::thread::Builder::new().spawn(move || {
            outbox.drain_into(stream);
            hub.writers.fetch_sub(1, Ordering::SeqCst);
        });
        if spawned.is_err() {
            self.writers.fetch_sub(1, Ordering::SeqCst);
        }
        spawned.map(drop)
    }

    fn read_loop(&self, id: ConnectionId, mut stream: UnixStream) {
        loop {
            let inbound = match read_frame(&mut stream) {
                Ok(body) => match decode(&body) {
                    Ok(message) => Inbound::Message(message),
                    Err(detail) => Inbound::Malformed(detail),
                },
                Err(ReadError::TooLarge(length)) => Inbound::TooLarge(length),
                Err(ReadError::Closed | ReadError::Io(_)) => break,
            };
            let stop = !matches!(inbound, Inbound::Message(_));
            self.with_state(|state, now| state.broker.receive(id, inbound, now));
            if stop {
                // The stream cannot be resynchronized after a bad frame.
                break;
            }
        }
        self.with_state(|state, now| state.broker.close(id, CloseCause::Disconnected, now));
    }

    /// Wait until every writer has flushed, then force the rest closed.
    fn await_writers(&self, outboxes: &[Arc<Outbox>]) {
        let deadline = Instant::now() + FLUSH_DEADLINE;
        while self.writers.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            std::thread::sleep(POLL_INTERVAL);
        }
        for outbox in outboxes {
            outbox.abort();
        }
    }
}

impl State {
    /// Deliver sends and close connections, returning the decisions to log.
    /// An overflowing outbound buffer disconnects its client, which can free
    /// capacity for others, so effects are applied until none remain.
    fn apply(&mut self, effects: Effects, now: Instant) -> Vec<DecisionEvent> {
        let mut events = Vec::new();
        let mut pending = vec![effects];
        while let Some(effects) = pending.pop() {
            events.extend(effects.events);
            for (id, message) in effects.sends {
                let Some(outbox) = self.outboxes.get(&id) else {
                    continue;
                };
                if outbox.push(encode(&message)).is_err() {
                    outbox.abort();
                    self.outboxes.remove(&id);
                    pending.push(self.broker.close(id, CloseCause::OutboundOverflow, now));
                }
            }
            for id in effects.closes {
                if let Some(outbox) = self.outboxes.remove(&id) {
                    outbox.finish();
                }
            }
        }
        events
    }
}

/// A connection's bounded queue of encoded frames awaiting its writer.
struct Outbox {
    queue: Mutex<Queue>,
    ready: Condvar,
    limit: usize,
    socket: UnixStream,
}

#[derive(Default)]
struct Queue {
    frames: std::collections::VecDeque<Vec<u8>>,
    bytes: usize,
    finishing: bool,
    aborted: bool,
}

struct Overflow;

impl Outbox {
    fn new(socket: UnixStream, limit: usize) -> Self {
        Self {
            queue: Mutex::default(),
            ready: Condvar::new(),
            limit,
            socket,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push(&self, frame: Vec<u8>) -> Result<(), Overflow> {
        let mut queue = self.lock();
        if queue.bytes + frame.len() > self.limit {
            return Err(Overflow);
        }
        queue.bytes += frame.len();
        queue.frames.push_back(frame);
        self.ready.notify_one();
        Ok(())
    }

    /// Close the socket once every queued frame is written.
    fn finish(&self) {
        self.lock().finishing = true;
        self.ready.notify_one();
    }

    /// Drop queued frames and close the socket now, waking blocked threads.
    fn abort(&self) {
        let mut queue = self.lock();
        queue.aborted = true;
        queue.frames.clear();
        drop(queue);
        self.ready.notify_one();
        let _ = self.socket.shutdown(SocketShutdown::Both);
    }

    fn next(&self) -> Option<Vec<u8>> {
        let mut queue = self.lock();
        loop {
            if queue.aborted {
                return None;
            }
            if let Some(frame) = queue.frames.pop_front() {
                queue.bytes -= frame.len();
                return Some(frame);
            }
            if queue.finishing {
                return None;
            }
            queue = self
                .ready
                .wait(queue)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn drain_into(&self, mut stream: UnixStream) {
        while let Some(frame) = self.next() {
            if stream.write_all(&frame).is_err() {
                break;
            }
        }
        let _ = stream.shutdown(SocketShutdown::Both);
    }
}

#[cfg(test)]
mod tests;
