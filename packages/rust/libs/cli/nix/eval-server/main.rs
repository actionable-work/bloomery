//! Linux-only dev binary. Build with build.sh from the repository root.
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char};
use std::fs::File;
use std::io::{self, Seek};
use std::os::fd::{AsRawFd, FromRawFd};

unsafe extern "C" {
    fn load_checks(path: *const c_char, system: *const c_char) -> *const c_char;
    fn evaluate(name: *const c_char, out: *mut *const c_char) -> *const c_char;
    fn snapshot(path: *const c_char) -> *const c_char;
    fn memfd_create(name: *const c_char, flags: u32) -> i32;
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(status: i32) -> !;
}

fn buffer() -> io::Result<File> {
    // SAFETY: fresh anonymous descriptor, owned exclusively by this File.
    let fd = unsafe { memfd_create(c"eval".as_ptr(), 1) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

unsafe fn check(error: *const c_char) -> Result<(), String> {
    if error.is_null() {
        Ok(())
    } else {
        // The bridge keeps the NUL-terminated error alive until the next call.
        Err(unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned())
    }
}

fn stats() -> Result<Value, String> {
    let file = buffer().map_err(|e| e.to_string())?;
    let path = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
    // SAFETY: called only after a successful load, path lives through the call.
    unsafe { check(snapshot(path.as_ptr()))? };
    serde_json::from_reader(file).map_err(|e| e.to_string())
}

#[path = "../src/fork_stats.rs"]
mod fork_stats;
use fork_stats::delta;

fn child(name: &CStr, base: &Value) -> Result<Value, String> {
    let mut out = std::ptr::null();
    // SAFETY: one evaluation per child. Copy the borrowed path before snapshot.
    let drv = unsafe {
        check(evaluate(name.as_ptr(), &mut out))?;
        CStr::from_ptr(out)
            .to_str()
            .map_err(|e| e.to_string())?
            .to_owned()
    };
    Ok(json!({"drvPath":drv,"stats":delta(base,&stats()?)?,"error":null}))
}

struct Job {
    pid: i32,
    attr: String,
    file: File,
}

impl Job {
    fn finish(mut self) {
        let mut status = 0;
        let row = loop {
            // SAFETY: wait only for the specific child we spawned.
            let pid = unsafe { waitpid(self.pid, &mut status, 0) };
            if pid < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if pid != self.pid || status != 0 {
                break Err(format!("worker failed (waitpid {pid}, status {status})"));
            }
            break self
                .file
                .rewind()
                .and_then(|_| serde_json::from_reader(self.file).map_err(io::Error::other))
                .map_err(|e| e.to_string());
        };
        let mut value: Value =
            row.unwrap_or_else(|e| json!({"drvPath":null,"stats":null,"error":e}));
        value["attr"] = json!(self.attr);
        println!("{value}");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let reference = args.next().ok_or("expected path:. or path:.?dir=...")?;
    if reference != "path:." && !reference.starts_with("path:.?dir=") {
        return Err("expected path:. reference".into());
    }
    let path = CString::new(reference.replacen(
        "path:.",
        &format!("path:{}", std::env::current_dir()?.display()),
        1,
    ))?;
    let system = CString::new(args.next().ok_or("expected system")?)?;
    let jobs: usize = args.next().ok_or("expected concurrency")?.parse()?;
    if !(1..=32).contains(&jobs) {
        return Err("expected 1..32 workers".into());
    }
    let prefix = format!("checks.{}.", system.to_str()?);
    let mut inputs = Vec::new();
    for line in io::stdin().lines() {
        let attr = line?;
        let name = CString::new(
            attr.strip_prefix(&prefix)
                .ok_or("unexpected check prefix")?,
        )?;
        inputs.push((attr, name));
    }
    // SAFETY: no Rust threads. The bridge checks Nix quiescence and installs
    // GC fork hooks. No further Nix calls in the parent after this snapshot.
    unsafe { check(load_checks(path.as_ptr(), system.as_ptr()))? };
    let base = stats()?;
    let mut pending = VecDeque::<Job>::new();
    for (attr, name) in inputs {
        if pending.len() == jobs {
            pending.pop_front().unwrap().finish();
        }
        let file = match buffer() {
            Ok(file) => file,
            Err(error) => {
                for job in pending {
                    job.finish();
                }
                return Err(error.into());
            }
        };
        // SAFETY: single-threaded parent, with Boehm fork handlers installed.
        let pid = unsafe { fork() };
        if pid == 0 {
            let row = child(&name, &base)
                .unwrap_or_else(|e| json!({"drvPath":null,"stats":null,"error":e}));
            let failed = serde_json::to_writer(file, &row).is_err();
            // Never finalize inherited Nix state.
            unsafe { _exit(i32::from(failed)) }
        }
        if pid < 0 {
            let err = io::Error::last_os_error();
            for job in pending {
                job.finish();
            }
            return Err(err.into());
        }
        pending.push_back(Job { pid, attr, file });
    }
    for job in pending {
        job.finish();
    }
    Ok(())
}
