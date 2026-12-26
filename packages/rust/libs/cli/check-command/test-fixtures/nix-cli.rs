//! Strict file-backed subprocess fixture. This executable never invokes Nix.
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

fn claim(root: &Path, args: &[u8]) -> io::Result<PathBuf> {
    let lock = root.join("lock");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match fs::create_dir(&lock) {
            Ok(()) => break,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if Instant::now() >= deadline {
                    return Err(io::Error::other("fixture call lock timed out"));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
    let result = (|| {
        let mut calls = fs::read_dir(root)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.file_name().unwrap() != "lock")
            .collect::<Vec<_>>();
        calls.sort();
        let mut remaining = calls
            .into_iter()
            .filter(|path| !path.join("started").exists());
        let first = remaining
            .next()
            .ok_or_else(|| io::Error::other("unexpected extra fixture call"))?;
        // Only explicitly grouped siblings can start in either order.
        // Still claim each exact argv once, before starting the next group.
        let call = if let Ok(group) = fs::read(first.join("group")) {
            std::iter::once(first)
                .chain(remaining)
                .take_while(|p| fs::read(p.join("group")).is_ok_and(|g| g == group))
                .find(|p| fs::read(p.join("args")).is_ok_and(|expected| expected == args))
                .ok_or_else(|| io::Error::other("unexpected grouped argv"))?
        } else {
            first
        };
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(call.join("started"))?;
        Ok(call)
    })();
    fs::remove_dir(lock)?;
    result
}

fn run(root: &Path) -> io::Result<i32> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let encoded = args
        .iter()
        .flat_map(|arg| arg.bytes().chain([0]))
        .collect::<Vec<_>>();
    let call = claim(root, &encoded)?;
    fs::write(call.join("actual-args"), &encoded)?;
    if encoded != fs::read(call.join("args"))? {
        return Err(io::Error::other(format!("unexpected argv: {args:?}")));
    }
    let cwd = fs::canonicalize(std::env::current_dir()?)?;
    if cwd != PathBuf::from(fs::read_to_string(call.join("cwd"))?) {
        return Err(io::Error::other("unexpected working directory"));
    }
    if call.join("stats").exists() {
        let stats = std::env::var_os("NIX_SHOW_STATS_PATH")
            .ok_or_else(|| io::Error::other("missing statistics destination"))?;
        fs::copy(call.join("stats"), stats)?;
    }
    if call.join("stdin").exists() {
        let mut input = Vec::new();
        io::stdin().read_to_end(&mut input)?;
        fs::write(call.join("actual-stdin"), &input)?;
        if input != fs::read(call.join("stdin"))? {
            return Err(io::Error::other("unexpected stdin"));
        }
    }
    if call.join("edit-path").exists() {
        let path = fs::read_to_string(call.join("edit-path"))?;
        fs::write(cwd.join(path), fs::read(call.join("edit-contents"))?)?;
    }
    io::stdout().write_all(&fs::read(call.join("stdout"))?)?;
    io::stderr().write_all(&fs::read(call.join("stderr"))?)?;
    if let Ok(target) = fs::read_to_string(call.join("wait-for")) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !Path::new(&target).exists() {
            if Instant::now() >= deadline {
                return Err(io::Error::other("dependent invocation never arrived"));
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
    if call.join("block").exists() {
        if call.join("hold-pipes").exists() {
            let _holder = std::process::Command::new(std::env::current_exe()?)
                .arg("hold-pipes")
                .arg(&call)
                .spawn()?;
        } else {
            fs::write(call.join("blocked"), b"")?;
        }
        // The adapter must cancel this owned child. Bound the wait so regressions fail.
        thread::sleep(Duration::from_secs(10));
        return Err(io::Error::other("fixture was not canceled"));
    }
    let status = fs::read_to_string(call.join("status"))?
        .parse()
        .map_err(io::Error::other)?;
    fs::write(call.join("finished"), b"")?;
    Ok(status)
}

/// Call records live beside the workspace so checks that scan the workspace
/// never observe the fixture writing them.
fn records_dir(workspace: &Path) -> PathBuf {
    let name = workspace.file_name().expect("fixture workspace name");
    workspace.with_file_name(format!("{}.nix-fixture", name.to_string_lossy()))
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("hold-pipes") {
        let call = PathBuf::from(std::env::args_os().nth(2).unwrap());
        let marker = call.join("block");
        let lock = fs::File::create(call.join("holder-lock")).unwrap();
        lock.lock().unwrap();
        fs::write(call.join("blocked"), b"").unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        return;
    }
    let root = records_dir(&std::env::current_dir().expect("fixture cwd"));
    match run(&root) {
        Ok(status) => std::process::exit(status),
        Err(error) => {
            let _ = fs::write(
                root.join(format!("error-{}", std::process::id())),
                error.to_string(),
            );
            eprintln!("Nix subprocess fixture: {error}");
            std::process::exit(91);
        }
    }
}
