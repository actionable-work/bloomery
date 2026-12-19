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

/// Connect to the socket at `path`, waiting at most `timeout` for room in a
/// full listen backlog. The timeout also bounds every later write.
#[cfg(target_os = "linux")]
pub fn connect_bounded(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> io::Result<UnixStream> {
    use std::ffi::c_long;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    #[repr(C)]
    struct TimeVal {
        seconds: c_long,
        microseconds: c_long,
    }
    #[repr(C)]
    struct SocketAddress {
        family: u16,
        path: [u8; 108],
    }
    unsafe extern "C" {
        fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const TimeVal, len: u32) -> i32;
        fn connect(fd: i32, address: *const SocketAddress, len: u32) -> i32;
    }
    // The generic Linux values, as for `peer_uid`.
    const AF_UNIX: i32 = 1;
    const SOCK_STREAM: i32 = 1;
    const SOCK_CLOEXEC: i32 = 0o2_000_000;
    const SOL_SOCKET: i32 = 1;
    const SO_SNDTIMEO: i32 = 21;

    let bytes = path.as_os_str().as_bytes();
    let mut address = SocketAddress {
        family: AF_UNIX as u16,
        path: [0; 108],
    };
    if bytes.len() >= address.path.len() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the socket path is too long or contains a NUL byte",
        ));
    }
    address.path[..bytes.len()].copy_from_slice(bytes);
    // A zero timeout would mean "wait forever" to the kernel.
    let timeout = timeout.max(std::time::Duration::from_millis(1));
    let value = TimeVal {
        seconds: c_long::try_from(timeout.as_secs()).unwrap_or(c_long::MAX),
        microseconds: timeout.subsec_micros() as c_long,
    };
    // SAFETY: plain system calls on a descriptor this function owns, with
    // correctly sized `timeval` and `sockaddr_un` buffers.
    unsafe {
        let fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = OwnedFd::from_raw_fd(fd);
        let length = std::mem::size_of::<TimeVal>() as u32;
        if setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &value, length) != 0 {
            return Err(io::Error::last_os_error());
        }
        let length = std::mem::size_of::<SocketAddress>() as u32;
        if connect(fd, &address, length) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(UnixStream::from(owned))
    }
}

/// Elsewhere a full backlog refuses the connection at once; the timeout
/// bounds later writes.
#[cfg(not(target_os = "linux"))]
pub fn connect_bounded(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    stream.set_write_timeout(Some(timeout.max(std::time::Duration::from_millis(1))))?;
    Ok(stream)
}
