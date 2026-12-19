//! The few system calls the standard library does not expose.

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};

static TERMINATION_REQUESTED: AtomicBool = AtomicBool::new(false);

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

type SignalHandler = Option<extern "C" fn(i32)>;

unsafe extern "C" {
    fn signal(signal: i32, handler: SignalHandler) -> SignalHandler;
    fn getuid() -> u32;
}

extern "C" fn handle_termination(_signal: i32) {
    TERMINATION_REQUESTED.store(true, Ordering::SeqCst);
}

/// Route SIGTERM and SIGINT to a flag that [`termination_requested`] reads.
pub fn install_termination_handlers() {
    TERMINATION_REQUESTED.store(false, Ordering::SeqCst);
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        signal(SIGTERM, Some(handle_termination));
        signal(SIGINT, Some(handle_termination));
    }
}

pub fn termination_requested() -> bool {
    TERMINATION_REQUESTED.load(Ordering::SeqCst)
}

pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

/// The user id of the process on the other end of `stream`.
#[cfg(target_os = "linux")]
pub fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;

    #[repr(C)]
    struct Credentials {
        pid: i32,
        uid: u32,
        gid: u32,
    }
    unsafe extern "C" {
        fn getsockopt(
            fd: i32,
            level: i32,
            name: i32,
            value: *mut Credentials,
            len: *mut u32,
        ) -> i32;
    }
    // The generic Linux values, shared by x86_64 and aarch64 (not by
    // architectures with their own socket ABI, such as mips or sparc).
    const SOL_SOCKET: i32 = 1;
    const SO_PEERCRED: i32 = 17;
    let mut credentials = Credentials {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<Credentials>() as u32;
    // SAFETY: the descriptor is a live socket and the buffer is a correctly
    // sized `ucred`; the kernel writes at most `length` bytes.
    let result = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            &mut credentials,
            &mut length,
        )
    };
    (result == 0).then_some(credentials.uid)
}

/// Peer credentials use other calls on macOS and the BSDs; decisions there
/// carry no peer uid until fairness needs one.
#[cfg(not(target_os = "linux"))]
pub fn peer_uid(_stream: &UnixStream) -> Option<u32> {
    None
}
