//! Service lifecycle for Unix test runners. Dispatch WORKER to supervise()
//! before parsing runner arguments. Command output stays with the caller.
const fn require_supported_os(os: &str) {
    assert!(
        matches!(os.as_bytes(), b"linux" | b"macos"),
        "bloomery-test-service requires Linux or macOS"
    );
}

const _: () = require_supported_os(std::env::consts::OS);

mod group;
mod process;
mod signals;
use group::{Group, Stop};
mod package;
pub use package::run_package;
mod protocol;
mod supervisor;
use protocol::Variables;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::{
    fs::OpenOptionsExt,
    net::UnixStream,
    process::{CommandExt, ExitStatusExt},
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};
pub use supervisor::{WORKER, supervise};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

enum Event {
    Ready(usize, Result<Variables, &'static str>),
    Gone(usize),
    Signal(i32),
    Done(io::Result<bool>),
}

struct Service {
    worker: Child,
    monitor: Option<thread::JoinHandle<()>>,
    socket: UnixStream,
    log: File,
    reader: Option<thread::JoinHandle<Vec<String>>>,
}

fn logfile() -> io::Result<File> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("bloomery-log-{}-{id}", std::process::id()));
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    fs::remove_file(path)?;
    Ok(file)
}

impl Service {
    fn start(worker: Command, id: usize, tx: mpsc::Sender<Event>) -> io::Result<Self> {
        Self::start_on(worker, id, tx, UnixStream::pair()?)
    }

    fn start_on(
        mut worker: Command,
        id: usize,
        tx: mpsc::Sender<Event>,
        (socket, peer): (UnixStream, UnixStream),
    ) -> io::Result<Self> {
        let log = logfile()?;
        let mut stream = BufReader::new(socket.try_clone()?);
        let monitor_socket = socket.try_clone()?;
        let worker = worker
            .process_group(0)
            .stdin(OwnedFd::from(peer))
            .stdout(Stdio::null())
            .stderr(log.try_clone()?)
            .spawn()?;
        // The service may leave inherited stdout descriptors behind.
        // Observe the supervisor independently, including during the command.
        let pid = worker.id() as i32;
        let monitor = thread::spawn(move || {
            let _ = process::exited(pid, false);
            let _ = monitor_socket.shutdown(Shutdown::Both);
        });
        let reader = thread::spawn(move || {
            let mut private = Vec::new();
            let _ = tx.send(Event::Ready(id, protocol::read(&mut stream, &mut private)));
            let _ = io::copy(&mut stream, &mut io::sink());
            let _ = tx.send(Event::Gone(id));
            private
        });
        Ok(Self {
            worker,
            socket,
            log,
            reader: Some(reader),
            monitor: Some(monitor),
        })
    }
}
impl Stop for Service {
    fn stop(&self) {
        let _ = self.socket.shutdown(Shutdown::Write);
    }
}

impl Service {
    fn finish(&mut self, private: &mut Vec<String>) -> Result<(), &'static str> {
        if let Some(monitor) = self.monitor.take() {
            let _ = monitor.join();
        }
        let status = self.worker.wait();
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            let Ok(values) = reader.join() else {
                return Err("service reader failed");
            };
            private.extend(values);
        }
        match status
            .ok()
            .and_then(|s| s.code())
            .and_then(|c| u8::try_from(c).ok())
        {
            Some(0) => Ok(()),
            Some(supervisor::TIMEOUT) => Err("service stop deadline exceeded"),
            Some(supervisor::UNCLEAN) => Err("service exited non-zero or by signal on stop"),
            Some(supervisor::EARLY) => Err("service exited before stop"),
            _ => Err("service supervisor failed"),
        }
    }

    fn print_log(&mut self, values: &[String], stderr: &mut impl Write) {
        let mut bytes = Vec::new();
        if self
            .log
            .rewind()
            .and_then(|_| self.log.read_to_end(&mut bytes))
            .is_err()
        {
            return;
        }
        let text = String::from_utf8_lossy(&bytes);
        let _ = stderr.write_all(protocol::redact(&text, values).as_bytes());
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.reader.is_some() {
            self.stop();
            let _ = self.finish(&mut Vec::new());
        }
    }
}

struct Run {
    services: Group<Service>,
    interrupted: Option<i32>,
    variables: Variables,
    private: Vec<String>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
}

impl Run {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            services: Group::new(),
            interrupted: None,
            variables: Variables::new(),
            private: vec![],
            tx,
            rx,
        }
    }

    fn prepare(&mut self, workers: Vec<Command>, timeout: Duration) -> Result<(), &'static str> {
        self.services.expect(workers.len());
        let start = Instant::now();
        for (id, worker) in workers.into_iter().enumerate() {
            let service =
                Service::start(worker, id, self.tx.clone()).map_err(|_| "cannot start service")?;
            self.services.start(service);
        }
        while !self.services.can_execute() {
            let event = self
                .rx
                .recv_timeout(timeout.saturating_sub(start.elapsed()))
                .map_err(|_| "service readiness deadline exceeded")?;
            match event {
                Event::Ready(id, Ok(vars)) => {
                    if vars.keys().any(|key| self.variables.contains_key(key)) {
                        self.services.fail(id, "duplicate service variable");
                        return Err("service startup failed");
                    }
                    self.variables.extend(vars);
                    self.services.ready();
                }
                Event::Ready(id, Err(reason)) => {
                    self.services.fail(id, reason);
                    return Err("service startup failed");
                }
                Event::Gone(id) => {
                    self.services.fail(id, "service exited during startup");
                    return Err("service startup failed");
                }
                Event::Signal(sig) => {
                    self.interrupted = Some(sig);
                    self.services.stop();
                    return Err("service startup interrupted");
                }
                Event::Done(_) => unreachable!(),
            }
        }
        Ok(())
    }

    fn execute(&mut self, command: &mut Command) -> Result<ExitStatus, &'static str> {
        let mut child = command
            .envs(&self.variables)
            .process_group(0)
            .spawn()
            .map_err(|_| "cannot start command")?;
        let group = child.id() as i32;
        let tx = self.tx.clone();
        let waiter = thread::spawn(move || {
            let _ = tx.send(Event::Done(process::exited(group, true)));
        });
        let status = loop {
            match self.rx.recv().unwrap() {
                Event::Done(status) => {
                    self.services.stop();
                    break status;
                }
                Event::Signal(sig) => self.services.signal(|| process::signal_group(group, sig)),
                Event::Gone(id) => {
                    self.services.fail(id, "service exited during command");
                    process::signal_group(group, 9);
                }
                Event::Ready(..) => unreachable!(),
            }
        };
        let _ = waiter.join();
        if !matches!(status, Ok(true)) {
            process::signal_group(group, 9);
        }
        let result = child.wait().map_err(|_| "cannot wait for command");
        match status {
            Ok(true) => result,
            Ok(false) => Err("command stopped, interactive terminal input is unsupported"),
            Err(_) => Err("cannot observe command"),
        }
    }

    fn finish(
        mut self,
        status: Result<ExitStatus, &'static str>,
        stderr: &mut impl Write,
    ) -> ExitCode {
        self.services.stop();
        for id in 0..self.services.members.len() {
            if let Err(reason) = self.services.members[id].finish(&mut self.private) {
                self.services.fail(id, reason);
            }
        }
        // Other services may announce while a failed peer is being stopped.
        for event in self.rx.try_iter() {
            if let Event::Ready(id, Err(reason)) = event
                && reason != protocol::EOF
            {
                self.services.fail(id, reason);
            }
        }
        let failed = self.services.errors().next().is_some();
        if let Err(reason) = status {
            let _ = writeln!(stderr, "{reason}");
        }
        if failed || !status.is_ok_and(|s| s.success()) {
            for (id, reason) in self.services.errors() {
                let _ = writeln!(stderr, "service {id}: {reason}");
            }
            for service in &mut self.services.members {
                service.print_log(&self.private, stderr);
            }
        }
        if let Some(sig) = self.interrupted {
            return ExitCode::from(128 + sig as u8);
        }
        match status {
            Ok(s) if !failed || !s.success() => {
                ExitCode::from(s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(1)) as u8)
            }
            _ => ExitCode::FAILURE,
        }
    }
}

fn supervisor_command(path: &Path) -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(WORKER).arg(std::path::absolute(path)?);
    Ok(command)
}

/// Start all services before awaiting any response. Run one command with their
/// combined environment, then stop every group before returning its status.
pub fn run(
    programs: &[PathBuf],
    timeout: Duration,
    command: &mut Command,
    stderr: &mut impl Write,
) -> ExitCode {
    let mut run = Run::new();
    let Ok(_signals) = signals::Subscription::install(run.tx.clone()) else {
        return run.finish(Err("cannot register signals"), stderr);
    };
    let workers = programs
        .iter()
        .map(|p| supervisor_command(p))
        .collect::<io::Result<Vec<_>>>();
    let result = workers
        .map_err(|_| "cannot resolve service")
        .and_then(|workers| run.prepare(workers, timeout))
        .and_then(|()| run.execute(command));
    run.finish(result, stderr)
}

#[cfg(test)]
mod tests;
