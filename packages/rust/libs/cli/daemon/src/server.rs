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

/// A listening socket. One the daemon bound itself removes its path when
/// dropped; one inherited through socket activation leaves the path to the
/// socket unit that owns it.
pub struct Listener {
    socket: UnixListener,
    path: PathBuf,
    owns_path: bool,
}

/// The descriptor systemd passes first to a socket-activated service.
const FIRST_ACTIVATION_FD: i32 = 3;

/// Why the socket-activation environment cannot be served.
#[derive(Debug, PartialEq, Eq)]
pub enum ActivationError {
    /// `LISTEN_PID` names this process but `LISTEN_FDS` is unset.
    Missing,
    /// `LISTEN_FDS` is not a descriptor count.
    Malformed(String),
    /// The service was passed a number of descriptors other than one.
    Count(usize),
    /// The descriptor is not a socket.
    NotSocket,
    /// The descriptor is a socket of another family than Unix.
    NotUnix,
    /// The descriptor is a datagram or sequenced-packet socket.
    NotStream,
    /// The descriptor is a stream socket that is not listening.
    NotListening,
    /// The descriptor could not be inspected or configured.
    Io(io::ErrorKind),
}

impl fmt::Display for ActivationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(
                formatter,
                "LISTEN_PID names this process but LISTEN_FDS is unset"
            ),
            Self::Malformed(value) => {
                write!(formatter, "LISTEN_FDS is not a descriptor count: {value:?}")
            }
            Self::Count(count) => write!(
                formatter,
                "socket activation passed {count} descriptors; the daemon serves exactly one"
            ),
            Self::NotSocket => write!(formatter, "the activation descriptor is not a socket"),
            Self::NotUnix => write!(formatter, "the activation socket is not a Unix socket"),
            Self::NotStream => write!(formatter, "the activation socket is not a stream socket"),
            Self::NotListening => write!(formatter, "the activation socket is not listening"),
            Self::Io(kind) => write!(formatter, "cannot use the activation descriptor: {kind}"),
        }
    }
}

impl std::error::Error for ActivationError {}

/// The inherited listening descriptor named by the socket-activation
/// variables `LISTEN_PID` and `LISTEN_FDS`, if they address process `pid`.
/// Variables meant for another process, or none at all, mean the daemon was
/// started without activation. Activation addressed to this process must
/// pass exactly one descriptor; the daemon never falls back to binding then.
pub fn activation_descriptor(
    listen_pid: Option<&str>,
    listen_fds: Option<&str>,
    pid: u32,
) -> Result<Option<i32>, ActivationError> {
    if listen_pid.and_then(|value| value.parse::<u32>().ok()) != Some(pid) {
        return Ok(None);
    }
    let Some(value) = listen_fds else {
        return Err(ActivationError::Missing);
    };
    match value.parse::<usize>() {
        Ok(1) => Ok(Some(FIRST_ACTIVATION_FD)),
        Ok(count) => Err(ActivationError::Count(count)),
        Err(_) => Err(ActivationError::Malformed(value.to_owned())),
    }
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
            if !metadata.file_type().is_socket() || metadata.uid() != crate::current_uid() {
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
            owns_path: true,
        })
    }

    /// Serve on a listening socket bound by someone else, such as a systemd
    /// socket unit, at `path`. The socket's owner, group and mode stay as its
    /// binder set them, and dropping the listener leaves the path in place.
    /// Anything but a listening Unix stream socket is refused.
    pub fn inherit(socket: UnixListener, path: &Path) -> Result<Self, ActivationError> {
        use std::os::fd::AsRawFd;
        let fd = socket.as_raw_fd();
        let kind = os::socket_kind(fd).map_err(|error| {
            if error.raw_os_error() == Some(os::ENOTSOCK) {
                ActivationError::NotSocket
            } else {
                ActivationError::Io(error.kind())
            }
        })?;
        // Fails unless the socket's family is Unix.
        socket.local_addr().map_err(|_| ActivationError::NotUnix)?;
        if !kind.stream {
            return Err(ActivationError::NotStream);
        }
        if !kind.listening {
            return Err(ActivationError::NotListening);
        }
        os::set_close_on_exec(fd).map_err(|error| ActivationError::Io(error.kind()))?;
        Ok(Self {
            socket,
            path: path.to_path_buf(),
            owns_path: false,
        })
    }

    /// The listener systemd passed through socket activation, if this process
    /// was started that way. The activation variables are cleared once read.
    pub fn activated(path: &Path) -> Result<Option<Self>, ActivationError> {
        let listen_pid = std::env::var("LISTEN_PID").ok();
        let listen_fds = std::env::var("LISTEN_FDS").ok();
        let pid = os::current_pid();
        let descriptor = activation_descriptor(listen_pid.as_deref(), listen_fds.as_deref(), pid);
        if listen_pid.is_some() || listen_fds.is_some() {
            os::clear_activation_environment();
        }
        let Some(descriptor) = descriptor? else {
            return Ok(None);
        };
        // SAFETY: socket activation hands this process sole ownership of the
        // descriptor, and nothing else in the daemon opens or closes it.
        let socket = unsafe {
            use std::os::fd::FromRawFd;
            UnixListener::from_raw_fd(descriptor)
        };
        Self::inherit(socket, path).map(Some)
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
        if self.owns_path {
            let _ = std::fs::remove_file(&self.path);
        }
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
/// every client, close the listener and remove a socket path it bound. `pressure` is
/// sampled every `pressure.sampleIntervalMs`.
pub fn serve(
    listener: Listener,
    config: &DaemonConfig,
    shutdown: &Shutdown,
    log: Box<dyn DecisionLog>,
    mut pressure: Box<dyn PressureSource>,
) -> io::Result<()> {
    listener.socket.set_nonblocking(true)?;
    let mut broker = Broker::new(config);
    broker.set_socket_path(listener.path().to_path_buf());
    let hub = Arc::new(Hub {
        state: Mutex::new(State {
            broker,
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
