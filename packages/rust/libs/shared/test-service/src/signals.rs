//! Relay signals into the same queue as readiness and command completion.
//! The handler never locks, allocates or waits for the receiver.
use super::Event;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{
    Mutex,
    atomic::{AtomicI32, Ordering},
    mpsc,
};
use std::thread;

static OUTPUT: AtomicI32 = AtomicI32::new(-1);
static TARGET: Mutex<Option<mpsc::Sender<Event>>> = Mutex::new(None);

extern "C" fn forward(sig: i32) {
    unsafe extern "C" {
        fn write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    }
    // SAFETY: the nonblocking socket stays open for the lifetime of the CLI.
    unsafe {
        write(
            OUTPUT.load(Ordering::Relaxed),
            std::ptr::from_ref(&(sig as u8)).cast(),
            1,
        );
    }
}

pub(super) struct Subscription([usize; 4]);

impl Subscription {
    pub fn install(tx: mpsc::Sender<Event>) -> io::Result<Self> {
        let mut target = TARGET.lock().unwrap();
        if target.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if OUTPUT.load(Ordering::Relaxed) == -1 {
            let (mut input, output) = UnixStream::pair()?;
            output.set_nonblocking(true)?;
            let output_fd = output.as_raw_fd();
            thread::Builder::new().spawn(move || {
                let _output = output;
                let mut byte = [0];
                while input.read_exact(&mut byte).is_ok() {
                    if let Some(tx) = &*TARGET.lock().unwrap() {
                        let _ = tx.send(Event::Signal(byte[0].into()));
                    }
                }
            })?;
            // The reader thread owns the output descriptor too.
            OUTPUT.store(output_fd, Ordering::Relaxed);
        }
        *target = Some(tx);
        // SAFETY: forward is an extern C handler using only async-signal-safe operations.
        Ok(Self(SIGNALS.map(|sig| unsafe {
            signal(sig, forward as *const () as usize)
        })))
    }
}

unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

const SIGNALS: [i32; 4] = [1, 2, 3, 15];

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut target = TARGET.lock().unwrap();
        for (sig, previous) in SIGNALS.into_iter().zip(self.0) {
            // SAFETY: restore the disposition returned by signal for this signal.
            unsafe {
                signal(sig, previous);
            }
        }
        *target = None;
    }
}
