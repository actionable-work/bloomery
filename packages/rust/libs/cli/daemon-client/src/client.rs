//! The admission client shared by every command that admits work.
//!
//! One connection multiplexes every acquirer of a run. Each exchange carries
//! a read deadline that any incoming message, heartbeats included, refreshes.
//! A run never hangs on the daemon: connecting and the handshake are bounded
//! by a short handshake deadline and happen outside the client's state lock,
//! writes time out, an unreachable daemon at the first connection or a
//! rejection degrades the run to local limits, and a daemon lost mid-run is
//! reconnected with backoff, degrading only the acquisitions attempted while
//! it stays away.

use crate::protocol::{
    ClientMessage, EvalKind, FRAME_LIMIT, LeaseId, LeaseRequest, PROTOCOL, Priority, RECORD_MINOR,
    RequestId, ServerMessage, decode, read_message, write_message,
};
use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Receives the client's warnings; the default forwards them to `tracing`.
pub type Warn = Arc<dyn Fn(&str) + Send + Sync>;

/// The clock the read deadline is measured on; tests substitute a fake one.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// How often a waiting acquire checks whether its caller gave up.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// How often the reader wakes to compare the read deadline with the clock.
const READ_TICK: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
}

impl Backoff {
    fn next(&self, current: Duration) -> Duration {
        (current * 2).clamp(self.initial, self.max)
    }

    /// `current` plus up to half again, so reconnecting clients spread out.
    fn jittered(&self, current: Duration) -> Duration {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        current + current.mul_f64(f64::from(nanos % 1000) / 2000.0)
    }
}

#[derive(Clone)]
pub struct ClientOptions {
    pub socket: PathBuf,
    pub identity: String,
    pub priority: Priority,
    /// The read deadline of every exchange; incoming messages refresh it.
    pub deadline: Duration,
    /// Bounds connecting, the handshake, and every write.
    pub handshake: Duration,
    /// How long an acquisition waits for a lost daemon before local limits.
    pub reconnect_budget: Duration,
    /// Delays between reconnection attempts and `Busy` retries.
    pub backoff: Backoff,
    pub(crate) clock: Clock,
}

impl ClientOptions {
    pub fn new(socket: PathBuf, identity: String) -> Self {
        Self {
            socket,
            identity,
            priority: Priority::Normal,
            deadline: Duration::from_secs(30),
            handshake: Duration::from_secs(2),
            reconnect_budget: Duration::from_secs(10),
            backoff: Backoff {
                initial: Duration::from_millis(50),
                max: Duration::from_secs(5),
            },
            clock: Arc::new(Instant::now),
        }
    }
}

/// A held lease, or local permission when no daemon admitted the work.
/// Dropping it releases the lease.
pub struct Permit {
    slots: Option<u32>,
    lease: Option<(u64, LeaseId)>,
    owner: Option<Arc<Inner>>,
}

impl Permit {
    fn local(lease: LeaseRequest) -> Self {
        let slots = match lease {
            LeaseRequest::Eval { .. } => None,
            LeaseRequest::Build { slots } => Some(slots),
        };
        Self {
            slots,
            lease: None,
            owner: None,
        }
    }

    /// The build job slots to use: the grant, or the requested slots locally.
    pub fn slots(&self) -> Option<u32> {
        self.slots
    }

    /// Whether the daemon admitted this work.
    pub fn admitted(&self) -> bool {
        self.lease.is_some()
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let (Some(owner), Some((generation, lease_id))) = (&self.owner, self.lease) {
            owner.release(generation, lease_id);
        }
    }
}

/// How one client admits its Nix work: an eval lease per evaluation, and a
/// build lease per batch asking for at most `jobs` slots. Only a daemon grant
/// becomes `--max-jobs`; without one the user's Nix configuration decides.
#[derive(Clone, Debug)]
pub struct Leases {
    admission: Admission,
    jobs: u32,
    waits: Arc<Mutex<std::collections::BTreeMap<String, Duration>>>,
}

impl Default for Leases {
    fn default() -> Self {
        Self::new(Admission::disabled(), None)
    }
}

impl Leases {
    /// Allow up to `jobs` slots per invocation, else the machine's parallelism.
    pub fn new(admission: Admission, jobs: Option<u32>) -> Self {
        let jobs = jobs.unwrap_or_else(local_jobs).max(1);
        Self {
            admission,
            jobs,
            waits: Arc::default(),
        }
    }

    /// The local limit on parallel work within one invocation.
    pub fn jobs(&self) -> usize {
        self.jobs as usize
    }

    /// Hold an eval lease of `kind` until the returned permit drops; `None`
    /// once `canceled` reports true first.
    pub fn eval(&self, kind: EvalKind, canceled: &dyn Fn() -> bool) -> Option<Permit> {
        self.acquire(LeaseRequest::Eval { eval: kind }, canceled)
    }

    /// Whether this command participates in machine admission.
    pub fn coordinated(&self) -> bool {
        self.admission.enabled()
    }

    /// Admit one request, adding the time it waited to the wait record.
    pub(crate) fn acquire(
        &self,
        request: LeaseRequest,
        canceled: &dyn Fn() -> bool,
    ) -> Option<Permit> {
        self.acquire_keyed(request, None, canceled)
    }

    /// Check a strict record before admission and again after a possible
    /// publisher releases the lease. Only the caller can validate a hit.
    pub fn with_record<T>(
        &self,
        kind: EvalKind,
        canceled: &dyn Fn() -> bool,
        lookup: impl Fn() -> Option<T>,
        key: impl FnOnce() -> Option<u64>,
        evaluate: impl FnOnce() -> T,
    ) -> Option<T> {
        if let Some(hit) = lookup() {
            return Some(hit);
        }
        let record_key = key();
        let _permit =
            self.acquire_keyed(LeaseRequest::Eval { eval: kind }, record_key, canceled)?;
        if record_key.is_some()
            && let Some(hit) = lookup()
        {
            return Some(hit);
        }
        Some(evaluate())
    }

    fn acquire_keyed(
        &self,
        request: LeaseRequest,
        record_key: Option<u64>,
        canceled: &dyn Fn() -> bool,
    ) -> Option<Permit> {
        let kind = match request {
            LeaseRequest::Eval { eval } => match eval {
                EvalKind::Planner => "planner",
                EvalKind::Catalog => "catalog",
                EvalKind::Profiling => "profiling",
                EvalKind::Cutoff => "cutoff",
            },
            LeaseRequest::Build { .. } => "build",
        };
        let start = Instant::now();
        let permit = self.admission.acquire_keyed(request, record_key, canceled);
        self.note_wait(&format!("lease:{kind}"), start.elapsed());
        permit
    }

    /// Add `elapsed` to the time the run spent waiting for `kind`. Waits of
    /// concurrent workers add up, so a total can exceed the run's duration.
    pub fn note_wait(&self, kind: &str, elapsed: Duration) {
        *lock(&self.waits).entry(kind.to_owned()).or_default() += elapsed;
    }

    /// Cumulative milliseconds waited so far, by kind.
    pub fn wait_ms(&self) -> std::collections::BTreeMap<String, u64> {
        lock(&self.waits)
            .iter()
            .map(|(kind, wait)| {
                (
                    kind.clone(),
                    u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                )
            })
            .collect()
    }

    fn build_request(&self, unbuilt: Option<usize>) -> LeaseRequest {
        // Without a complete closure let the daemon cap the full job limit.
        let count = unbuilt.unwrap_or(usize::MAX);
        let slots = self
            .jobs
            .min(u32::try_from(count).unwrap_or(u32::MAX))
            .max(1);
        LeaseRequest::Build { slots }
    }

    /// Wait for a build lease for one invocation that cannot be canceled.
    pub fn hold(&self, derivations: &[String]) -> (Permit, Option<u32>) {
        let count = derivations.iter().collect::<BTreeSet<_>>().len();
        self.build(Some(count), &|| false)
            .expect("an acquisition that is never canceled")
    }

    /// Hold a build lease for one invocation and return the granted job slots
    /// to pass as `--max-jobs`, if the daemon granted any; `None` once
    /// `canceled` reports true first.
    pub fn build(
        &self,
        unbuilt: Option<usize>,
        canceled: &dyn Fn() -> bool,
    ) -> Option<(Permit, Option<u32>)> {
        let request = self.build_request(unbuilt);
        let permit = self.acquire(request, canceled)?;
        let jobs = permit.admitted().then(|| permit.slots()).flatten();
        Some((permit, jobs))
    }
}

/// The job slots a build asks for by default: the machine's parallelism.
pub fn local_jobs() -> u32 {
    std::thread::available_parallelism()
        .map_or(1, |count| u32::try_from(count.get()).unwrap_or(u32::MAX))
}

/// The run's handle on the admission daemon. Clones share one connection.
#[derive(Clone, Default)]
pub struct Admission {
    inner: Option<Arc<Inner>>,
}

impl std::fmt::Debug for Admission {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Admission")
            .field("enabled", &self.enabled())
            .finish()
    }
}

impl Admission {
    /// Enable local fact sharing only for a live, registered check.
    /// The daemon receives no source, cache paths or analysis results.
    pub fn analysis_runtime(&self) -> Option<(PathBuf, u32)> {
        self.runtime_for(std::env::var_os("XDG_RUNTIME_DIR"))
    }

    fn runtime_for(&self, directory: Option<std::ffi::OsString>) -> Option<(PathBuf, u32)> {
        let inner = self.inner.as_ref()?;
        if !matches!(&*inner.lock(), State::Ready(link) if link.alive.load(Ordering::SeqCst)) {
            return None;
        }
        let runtime = directory?;
        Some((runtime.into(), bloomery_daemon_transport::current_uid()))
    }

    /// An admission handle that never opens a connection.
    pub fn disabled() -> Self {
        Self::default()
    }

    pub fn new(options: ClientOptions, warn: Warn) -> Self {
        Self {
            inner: Some(Arc::new(Inner {
                options,
                warn,
                state: Mutex::new(State::Idle),
                next_request: AtomicU64::new(1),
                generations: AtomicU64::new(0),
            })),
        }
    }

    pub fn enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// Connect and register the run's identity now instead of at the first
    /// acquisition, warning once if the daemon cannot be reached.
    pub fn register(&self) {
        if let Some(inner) = &self.inner {
            inner.start();
        }
    }

    /// Wait for the daemon to admit `lease`. Returns local permission when the
    /// run is not coordinated, and `None` once `canceled` reports true.
    pub fn acquire(&self, lease: LeaseRequest, canceled: &dyn Fn() -> bool) -> Option<Permit> {
        self.acquire_keyed(lease, None, canceled)
    }

    fn acquire_keyed(
        &self,
        lease: LeaseRequest,
        record_key: Option<u64>,
        canceled: &dyn Fn() -> bool,
    ) -> Option<Permit> {
        match &self.inner {
            Some(inner) => inner.acquire(lease, record_key, canceled),
            None => Some(Permit::local(lease)),
        }
    }

    /// Release every held lease and close the connection. Later acquisitions
    /// proceed under local limits.
    pub fn close(&self) {
        if let Some(inner) = &self.inner {
            inner.close();
        }
    }
}

struct Inner {
    options: ClientOptions,
    warn: Warn,
    state: Mutex<State>,
    next_request: AtomicU64,
    generations: AtomicU64,
}

enum State {
    /// No connection attempt yet.
    Idle,
    /// The first connection attempt is under way, outside the state lock.
    Connecting,
    Ready(Link),
    /// The daemon was lost; `degraded` once an acquisition fell back locally,
    /// `connecting` while one acquisition tries to reconnect.
    Lost {
        retry_at: Instant,
        backoff: Duration,
        since: Instant,
        degraded: bool,
        connecting: bool,
    },
    /// Local limits for the rest of the run.
    Local,
    Closed,
}

type Waiters = Arc<Mutex<HashMap<RequestId, Sender<Answer>>>>;

struct Link {
    minor: u32,
    generation: u64,
    writer: Arc<Mutex<UnixStream>>,
    waiters: Waiters,
    alive: Arc<AtomicBool>,
    /// Messages read so far, so tests can step a fake clock behind them.
    received: Arc<AtomicU64>,
    held: BTreeSet<LeaseId>,
}

impl Link {
    fn shutdown(&self) {
        let _ = lock(&self.writer).shutdown(std::net::Shutdown::Both);
    }
}

enum Answer {
    Admitted {
        lease_id: LeaseId,
        slots: Option<u32>,
    },
    Busy,
}

enum ConnectError {
    Unreachable(String),
    Rejected(String),
}

enum Submission {
    Local,
    Sent {
        generation: u64,
        request_id: RequestId,
        answer: Receiver<Answer>,
    },
    Wait(Instant),
}

/// What `submit` does next, decided under the state lock.
enum Step {
    Done(Submission),
    ConnectFirst,
    Reconnect(Duration),
    Send(Outgoing),
    Retry,
}

/// An acquire registered on a link, written once the state lock is released.
struct Outgoing {
    generation: u64,
    request_id: RequestId,
    message: ClientMessage,
    writer: Arc<Mutex<UnixStream>>,
    waiters: Waiters,
    alive: Arc<AtomicBool>,
    answer: Receiver<Answer>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sleep for `pause`, waking early to return true once `canceled` does.
fn pause_unless_canceled(pause: Duration, canceled: &dyn Fn() -> bool) -> bool {
    let until = Instant::now() + pause;
    loop {
        if canceled() {
            return true;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(left.min(CANCEL_POLL));
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn socket(&self) -> String {
        self.options.socket.display().to_string()
    }

    /// Make the first connection attempt if none was made yet. The attempt
    /// runs outside the state lock; concurrent acquirers wait for it.
    fn start(&self) {
        {
            let mut state = self.lock();
            if !matches!(*state, State::Idle) {
                return;
            }
            *state = State::Connecting;
        }
        let next = match self.connect(self.options.handshake) {
            Ok(link) => State::Ready(link),
            Err(ConnectError::Unreachable(cause)) => {
                (self.warn)(&format!(
                    "admission daemon at {} is unreachable ({cause}); running without admission",
                    self.socket()
                ));
                State::Local
            }
            Err(ConnectError::Rejected(message)) => {
                self.warn_rejected(&message);
                State::Local
            }
        };
        let mut state = self.lock();
        if matches!(*state, State::Connecting) {
            *state = next;
        } else if let State::Ready(link) = next {
            // The run closed while connecting.
            link.shutdown();
        }
    }

    fn warn_rejected(&self, message: &str) {
        (self.warn)(&format!(
            "admission daemon at {} rejected this client ({message}); running under local limits",
            self.socket()
        ));
    }

    /// Connect and complete the handshake within `bound`.
    fn connect(&self, bound: Duration) -> Result<Link, ConnectError> {
        let unreachable = |error: std::io::Error| ConnectError::Unreachable(error.to_string());
        let mut stream =
            crate::connect_bounded(&self.options.socket, bound).map_err(unreachable)?;
        stream
            .set_read_timeout(Some(bound.max(Duration::from_millis(1))))
            .map_err(unreachable)?;
        let hello = ClientMessage::Hello {
            version: PROTOCOL,
            identity: self.options.identity.clone(),
            priority: Some(self.options.priority),
        };
        write_message(&mut stream, &hello).map_err(unreachable)?;
        let (heartbeat, minor) = match read_message(&mut stream).map_err(unreachable)? {
            ServerMessage::Welcome {
                heartbeat_interval_ms,
                version,
                ..
            } => (Duration::from_millis(heartbeat_interval_ms), version.minor),
            ServerMessage::Reject { message, .. } => return Err(ConnectError::Rejected(message)),
            other => return Err(ConnectError::Unreachable(format!("unexpected {other:?}"))),
        };
        let deadline = self.options.deadline.max(heartbeat * 3);
        stream
            .set_read_timeout(Some(READ_TICK))
            .map_err(unreachable)?;
        stream
            .set_write_timeout(Some(self.options.handshake.max(Duration::from_millis(1))))
            .map_err(unreachable)?;
        let reader = stream.try_clone().map_err(unreachable)?;
        let link = Link {
            minor,
            generation: self.generations.fetch_add(1, Ordering::SeqCst) + 1,
            writer: Arc::new(Mutex::new(stream)),
            waiters: Waiters::default(),
            alive: Arc::new(AtomicBool::new(true)),
            received: Arc::new(AtomicU64::new(0)),
            held: BTreeSet::new(),
        };
        let answers = Answers {
            writer: Arc::clone(&link.writer),
            waiters: Arc::clone(&link.waiters),
            alive: Arc::clone(&link.alive),
            received: Arc::clone(&link.received),
            clock: Arc::clone(&self.options.clock),
            deadline,
        };
        std::thread::Builder::new()
            .spawn(move || answers.read(reader))
            .map_err(unreachable)?;
        Ok(link)
    }

    fn acquire(
        self: &Arc<Self>,
        lease: LeaseRequest,
        record_key: Option<u64>,
        canceled: &dyn Fn() -> bool,
    ) -> Option<Permit> {
        let mut busy_delay = self.options.backoff.initial;
        loop {
            if canceled() {
                return None;
            }
            match self.submit(lease, record_key) {
                Submission::Local => return Some(Permit::local(lease)),
                Submission::Wait(until) => {
                    let pause = until.saturating_duration_since(Instant::now());
                    std::thread::sleep(pause.min(CANCEL_POLL));
                }
                Submission::Sent {
                    generation,
                    request_id,
                    answer,
                } => match self.await_answer(&answer, generation, request_id, canceled)? {
                    Some(Answer::Admitted { lease_id, slots }) => {
                        return Some(self.leased(generation, lease_id, slots));
                    }
                    Some(Answer::Busy) => {
                        if pause_unless_canceled(busy_delay, canceled) {
                            return None;
                        }
                        busy_delay = self.options.backoff.next(busy_delay);
                    }
                    None => self.lost(generation),
                },
            }
        }
    }

    /// The answer to one request: `Some(None)` on connection loss, `None`
    /// when the caller gave up.
    fn await_answer(
        &self,
        answer: &Receiver<Answer>,
        generation: u64,
        request_id: RequestId,
        canceled: &dyn Fn() -> bool,
    ) -> Option<Option<Answer>> {
        loop {
            match answer.recv_timeout(CANCEL_POLL) {
                Ok(answer) => return Some(Some(answer)),
                Err(RecvTimeoutError::Disconnected) => return Some(None),
                Err(RecvTimeoutError::Timeout) if canceled() => {
                    self.abandon(generation, request_id, answer);
                    return None;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn leased(self: &Arc<Self>, generation: u64, lease_id: LeaseId, slots: Option<u32>) -> Permit {
        let mut state = self.lock();
        match &mut *state {
            State::Ready(link) if link.generation == generation => {
                link.held.insert(lease_id);
            }
            // The connection already closed, so the daemon reclaimed the lease.
            _ => {}
        }
        Permit {
            slots,
            lease: Some((generation, lease_id)),
            owner: Some(Arc::clone(self)),
        }
    }

    /// Send an acquire for `lease`, connecting or reconnecting first if needed.
    /// Connecting and writing happen outside the state lock.
    fn submit(&self, lease: LeaseRequest, record_key: Option<u64>) -> Submission {
        loop {
            match self.step(lease, record_key) {
                Step::Done(submission) => return submission,
                Step::ConnectFirst => self.start(),
                Step::Reconnect(bound) => self.reconnect(bound),
                Step::Send(outgoing) => return outgoing.send(),
                Step::Retry => {}
            }
        }
    }

    fn step(&self, lease: LeaseRequest, record_key: Option<u64>) -> Step {
        let mut state = self.lock();
        let now = Instant::now();
        match &mut *state {
            State::Idle => Step::ConnectFirst,
            State::Connecting => Step::Done(Submission::Wait(now + CANCEL_POLL)),
            State::Local | State::Closed => Step::Done(Submission::Local),
            State::Lost {
                retry_at,
                since,
                degraded,
                connecting,
                ..
            } => {
                let elapsed = now.duration_since(*since);
                if !*degraded && elapsed >= self.options.reconnect_budget {
                    *degraded = true;
                }
                if *connecting || now < *retry_at {
                    return Step::Done(if *degraded {
                        Submission::Local
                    } else if *connecting {
                        Submission::Wait(now + CANCEL_POLL)
                    } else {
                        Submission::Wait(*retry_at)
                    });
                }
                *connecting = true;
                // An acquisition still inside the budget waits no longer than
                // the budget allows.
                let bound = if *degraded {
                    self.options.handshake
                } else {
                    self.options
                        .handshake
                        .min(self.options.reconnect_budget - elapsed)
                };
                Step::Reconnect(bound)
            }
            State::Ready(link) if !link.alive.load(Ordering::SeqCst) => {
                *state = self.loss_state(now);
                Step::Retry
            }
            State::Ready(link) => Step::Send(self.register_acquire(link, lease, record_key)),
        }
    }

    /// One reconnection attempt, made outside the state lock.
    fn reconnect(&self, bound: Duration) {
        let result = self.connect(bound);
        let now = Instant::now();
        let mut state = self.lock();
        if !matches!(
            *state,
            State::Lost {
                connecting: true,
                ..
            }
        ) {
            // The run closed meanwhile.
            if let Ok(link) = result {
                link.shutdown();
            }
            return;
        }
        match result {
            Ok(link) => *state = State::Ready(link),
            Err(ConnectError::Rejected(message)) => {
                self.warn_rejected(&message);
                *state = State::Local;
            }
            Err(ConnectError::Unreachable(_)) => {
                if let State::Lost {
                    retry_at,
                    backoff,
                    connecting,
                    ..
                } = &mut *state
                {
                    *connecting = false;
                    *backoff = self.options.backoff.next(*backoff);
                    *retry_at = now + self.options.backoff.jittered(*backoff);
                }
            }
        }
    }

    fn loss_state(&self, now: Instant) -> State {
        (self.warn)(&format!(
            "lost the admission daemon at {}; reconnecting with backoff",
            self.socket()
        ));
        State::Lost {
            retry_at: now,
            backoff: self.options.backoff.initial,
            since: now,
            degraded: false,
            connecting: false,
        }
    }

    fn register_acquire(
        &self,
        link: &mut Link,
        lease: LeaseRequest,
        record_key: Option<u64>,
    ) -> Outgoing {
        let request_id = self.next_request.fetch_add(1, Ordering::SeqCst);
        let (sender, answer) = mpsc::channel();
        lock(&link.waiters).insert(request_id, sender);
        Outgoing {
            generation: link.generation,
            request_id,
            message: ClientMessage::Acquire {
                request_id,
                lease,
                record_key: record_key.filter(|_| link.minor >= RECORD_MINOR),
                estimated_memory_bytes: None,
            },
            writer: Arc::clone(&link.writer),
            waiters: Arc::clone(&link.waiters),
            alive: Arc::clone(&link.alive),
            answer,
        }
    }

    fn lost(&self, generation: u64) {
        let mut state = self.lock();
        if let State::Ready(link) = &*state
            && link.generation == generation
        {
            *state = self.loss_state(Instant::now());
        }
    }

    /// Forget a request the caller gave up on. An admission that the reader
    /// delivered just before is released here; one that arrives later is
    /// released by the reader.
    fn abandon(&self, generation: u64, request_id: RequestId, answer: &Receiver<Answer>) {
        let writer = match &*self.lock() {
            State::Ready(link) if link.generation == generation => {
                lock(&link.waiters).remove(&request_id);
                Some(Arc::clone(&link.writer))
            }
            _ => None,
        };
        if let (Some(writer), Ok(Answer::Admitted { lease_id, .. })) = (writer, answer.try_recv()) {
            let _ = write_message(&mut *lock(&writer), &ClientMessage::Release { lease_id });
        }
    }

    fn release(&self, generation: u64, lease_id: LeaseId) {
        let writer = match &mut *self.lock() {
            State::Ready(link) if link.generation == generation => {
                if !link.held.remove(&lease_id) {
                    return;
                }
                Arc::clone(&link.writer)
            }
            _ => return,
        };
        let _ = write_message(&mut *lock(&writer), &ClientMessage::Release { lease_id });
    }

    fn close(&self) {
        let previous = std::mem::replace(&mut *self.lock(), State::Closed);
        if let State::Ready(link) = previous {
            let mut writer = lock(&link.writer);
            for lease_id in &link.held {
                // A write that times out means the daemon is stuck; it reclaims
                // the rest when the connection closes.
                if write_message(
                    &mut *writer,
                    &ClientMessage::Release {
                        lease_id: *lease_id,
                    },
                )
                .is_err()
                {
                    break;
                }
            }
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Outgoing {
    fn send(self) -> Submission {
        let failed = {
            let mut writer = lock(&self.writer);
            let failed = write_message(&mut *writer, &self.message).is_err();
            if failed {
                // Stop the reader too, even while the daemon keeps sending,
                // so the daemon reclaims this link's leases.
                let _ = writer.shutdown(std::net::Shutdown::Both);
            }
            failed
        };
        if failed {
            self.alive.store(false, Ordering::SeqCst);
            lock(&self.waiters).remove(&self.request_id);
        }
        Submission::Sent {
            generation: self.generation,
            request_id: self.request_id,
            answer: self.answer,
        }
    }
}

/// The reader's half of a link: routes answers to their waiters until the
/// connection ends or stays silent past the read deadline.
struct Answers {
    writer: Arc<Mutex<UnixStream>>,
    waiters: Waiters,
    alive: Arc<AtomicBool>,
    received: Arc<AtomicU64>,
    clock: Clock,
    deadline: Duration,
}

impl Answers {
    /// An admission whose waiter is gone is released at once. On exit the
    /// socket is shut down, so the daemon reclaims what the link held.
    fn read(self, mut reader: UnixStream) {
        let mut frames = Frames::default();
        let mut last = (self.clock)();
        loop {
            let message = match frames.next(&mut reader) {
                Ok(Some(message)) => message,
                Ok(None) if (self.clock)().duration_since(last) < self.deadline => continue,
                Ok(None) | Err(_) => break,
            };
            last = (self.clock)();
            self.received.fetch_add(1, Ordering::SeqCst);
            let (request_id, answer) = match message {
                ServerMessage::Heartbeat => continue,
                ServerMessage::Admitted {
                    request_id,
                    lease_id,
                    slots,
                } => (request_id, Answer::Admitted { lease_id, slots }),
                ServerMessage::Busy { request_id, .. } => (request_id, Answer::Busy),
                _ => break,
            };
            // Removing the waiter and delivering to it under one lock lets
            // `abandon` find an admission either here or in its channel.
            let undelivered = {
                let mut waiters = lock(&self.waiters);
                match waiters.remove(&request_id) {
                    Some(waiter) => waiter.send(answer).err().map(|error| error.0),
                    None => Some(answer),
                }
            };
            if let Some(Answer::Admitted { lease_id, .. }) = undelivered {
                let release = ClientMessage::Release { lease_id };
                let _ = write_message(&mut *lock(&self.writer), &release);
            }
        }
        self.alive.store(false, Ordering::SeqCst);
        lock(&self.waiters).clear();
        let _ = reader.shutdown(std::net::Shutdown::Both);
    }
}

/// Reassembles frames across read timeouts, so a timeout never splits one.
#[derive(Default)]
struct Frames {
    buffer: Vec<u8>,
}

impl Frames {
    /// The next message, or `None` when a read timed out first.
    fn next(&mut self, stream: &mut impl Read) -> io::Result<Option<ServerMessage>> {
        loop {
            if let Some(body) = self.complete()? {
                return decode(&body)
                    .map(Some)
                    .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message));
            }
            let mut chunk = [0_u8; 4096];
            match stream.read(&mut chunk) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn complete(&mut self) -> io::Result<Option<Vec<u8>>> {
        let Some(prefix) = self.buffer.first_chunk::<4>() else {
            return Ok(None);
        };
        let length = u32::from_be_bytes(*prefix) as usize;
        if length > FRAME_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("frame of {length} bytes exceeds the frame limit"),
            ));
        }
        if self.buffer.len() < 4 + length {
            return Ok(None);
        }
        let body = self.buffer[4..4 + length].to_vec();
        self.buffer.drain(..4 + length);
        Ok(Some(body))
    }
}

#[cfg(test)]
mod tests;

mod waves;
pub use waves::Waves;
