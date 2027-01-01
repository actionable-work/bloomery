//! The few system calls the standard library does not expose.

use std::io;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};

static TERMINATION_REQUESTED: AtomicBool = AtomicBool::new(false);

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

type SignalHandler = Option<extern "C" fn(i32)>;

unsafe extern "C" {
    fn signal(signal: i32, handler: SignalHandler) -> SignalHandler;
    fn getpid() -> i32;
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

pub fn current_pid() -> u32 {
    // SAFETY: getpid has no preconditions and cannot fail.
    unsafe { getpid() as u32 }
}

/// Close `fd` across exec, as every descriptor the standard library opens is.
pub fn set_close_on_exec(fd: i32) -> io::Result<()> {
    unsafe extern "C" {
        fn fcntl(fd: i32, command: i32, ...) -> i32;
    }
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    // SAFETY: F_SETFD takes one integer argument and touches only the
    // descriptor's flags.
    if unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// What a descriptor is, as far as serving it as a listener needs.
#[derive(Debug, PartialEq, Eq)]
pub struct SocketKind {
    pub stream: bool,
    pub listening: bool,
}

/// The socket type and listening state of `fd`; `ENOTSOCK` when it is not a
/// socket at all.
#[cfg(target_os = "linux")]
pub fn socket_kind(fd: i32) -> io::Result<SocketKind> {
    unsafe extern "C" {
        fn getsockopt(
            fd: i32,
            level: i32,
            name: i32,
            value: *mut std::ffi::c_void,
            len: *mut u32,
        ) -> i32;
    }
    // The generic Linux values, as for `peer_uid`.
    const SOL_SOCKET: i32 = 1;
    const SO_TYPE: i32 = 3;
    const SO_ACCEPTCONN: i32 = 30;
    const SOCK_STREAM: i32 = 1;
    let option = |name| {
        let mut value: i32 = 0;
        let mut length = std::mem::size_of::<i32>() as u32;
        // SAFETY: both options write one int into a correctly sized buffer.
        let result =
            unsafe { getsockopt(fd, SOL_SOCKET, name, (&raw mut value).cast(), &mut length) };
        if result == 0 {
            Ok(value)
        } else {
            Err(io::Error::last_os_error())
        }
    };
    Ok(SocketKind {
        stream: option(SO_TYPE)? == SOCK_STREAM,
        listening: option(SO_ACCEPTCONN)? != 0,
    })
}

/// Socket activation is a systemd mechanism; elsewhere the descriptor is
/// taken as the listener it claims to be.
#[cfg(not(target_os = "linux"))]
pub fn socket_kind(_fd: i32) -> io::Result<SocketKind> {
    Ok(SocketKind {
        stream: true,
        listening: true,
    })
}

/// Remove the socket-activation variables so nothing later mistakes them for
/// its own.
pub fn clear_activation_environment() {
    for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
        // SAFETY: called once at startup, before the daemon starts any thread,
        // so nothing reads the environment concurrently.
        unsafe { std::env::remove_var(name) };
    }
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
            value: *mut std::ffi::c_void,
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
            (&raw mut credentials).cast(),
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

/// The `errno` for an operation that needs a socket on something else.
#[cfg(target_os = "linux")]
pub const ENOTSOCK: i32 = 88;
#[cfg(not(target_os = "linux"))]
pub const ENOTSOCK: i32 = 38;
