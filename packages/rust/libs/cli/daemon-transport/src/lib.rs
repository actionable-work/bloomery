//! Unix socket operations shared by daemon clients and the server.

use std::io;
use std::os::unix::net::UnixStream;

/// The real user ID of this process.
pub fn current_uid() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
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
    // The generic Linux values, shared by x86_64 and aarch64.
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
