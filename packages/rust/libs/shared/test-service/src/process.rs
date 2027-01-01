//! Observe exits without releasing the process-group leader's PID.
use std::io;

unsafe extern "C" {
    fn waitid(kind: i32, pid: u32, info: *mut SignalInfo, flags: i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

// Linux and Darwin siginfo_t start with signo, errno and code. Reserve
// aligned storage for the complete union without interpreting its payload.
#[repr(C, align(16))]
struct SignalInfo {
    header: [i32; 3],
    payload: [u8; 244],
}

pub(super) fn exited(pid: i32, observe_stops: bool) -> io::Result<bool> {
    const P_PID: i32 = 1;
    const WEXITED: i32 = 4;
    #[cfg(target_os = "macos")]
    const FLAGS: (i32, i32) = (0x20, 8);
    #[cfg(not(target_os = "macos"))]
    const FLAGS: (i32, i32) = (0x0100_0000, 2);
    let (nowait, stopped) = FLAGS;
    let flags = WEXITED | nowait | if observe_stops { stopped } else { 0 };
    let mut info = SignalInfo {
        header: [0; 3],
        payload: [0; 244],
    };
    loop {
        // SAFETY: storage covers siginfo_t and pid names our unreaped child.
        if unsafe { waitid(P_PID, pid as u32, &mut info, flags) } == 0 {
            // CLD_EXITED, CLD_KILLED or CLD_DUMPED.
            return Ok(matches!(info.header[2], 1..=3));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub(super) fn signal_group(group: i32, signal: i32) {
    if group > 1 {
        // SAFETY: a negative child PID targets only its isolated process group.
        unsafe {
            kill(-group, signal);
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{io, kill};
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    unsafe extern "C" {
        fn prctl(option: i32, ...) -> i32;
        fn getppid() -> i32;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    }

    pub(crate) fn protect(service: &mut Command) -> io::Result<()> {
        const SET_CHILD_SUBREAPER: i32 = 36;
        const SET_PDEATHSIG: i32 = 1;
        let parent = std::process::id() as i32;
        // SAFETY: the dedicated supervisor owns only this service tree.
        // After fork use only system calls, checking for death before prctl.
        unsafe {
            if prctl(SET_CHILD_SUBREAPER, 1usize, 0usize, 0usize, 0usize) != 0 {
                return Err(io::Error::last_os_error());
            }
            service.pre_exec(move || {
                if prctl(SET_PDEATHSIG, 9usize, 0usize, 0usize, 0usize) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if getppid() != parent {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            });
        }
        Ok(())
    }

    pub(crate) fn drain() -> io::Result<()> {
        const ECHILD: i32 = 10;
        const WNOHANG: i32 = 1;
        let children = format!("/proc/self/task/{}/children", std::process::id());
        loop {
            // SAFETY: this is the sole reaper, after waiting for the leader.
            match unsafe { waitpid(-1, std::ptr::null_mut(), WNOHANG) } {
                -1 => {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(ECHILD) {
                        return Ok(());
                    }
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err);
                    }
                }
                0 => {
                    // Orphans are adopted by the thread group leader. Their
                    // own children may be adopted in turn after each kill.
                    for pid in std::fs::read_to_string(&children)?.split_whitespace() {
                        let pid = pid.parse::<i32>().map_err(io::Error::other)?;
                        if pid > 1 {
                            // SAFETY: unreaped direct children cannot have reused PIDs.
                            if unsafe { kill(pid, 9) } != 0 {
                                return Err(io::Error::last_os_error());
                            }
                            // SAFETY: only this supervisor waits on its own children.
                            unsafe {
                                waitpid(pid, std::ptr::null_mut(), 0);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use linux::{drain, protect};
