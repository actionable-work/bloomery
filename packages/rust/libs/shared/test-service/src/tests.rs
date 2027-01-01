use super::*;
use std::os::unix::net::UnixListener;

const LIMIT: Duration = Duration::from_millis(900);

fn fixture(mode: &str) -> Command {
    let mut command =
        Command::new(std::env::var_os("BLOOMERY_TEST_SERVICE").expect("service fixture"));
    command.arg(mode);
    command
}

fn reexec(test: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", test, "--nocapture"]);
    command
}

fn worker(mode: &str) -> Command {
    let mut command = reexec("tests::worker_and_command");
    command.env("SERVICE_MODE", mode);
    command
}

fn invoke(workers: Vec<Command>, timeout: Duration) -> (ExitCode, String) {
    let mut run = Run::new();
    let result = run
        .prepare(workers, timeout)
        .and_then(|()| run.execute(&mut fixture("command")));
    let mut log = Vec::new();
    let code = run.finish(result, &mut log);
    (code, String::from_utf8(log).unwrap())
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-001"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-005"))]
fn worker_and_command() {
    if let Ok(mode) = std::env::var("SERVICE_MODE") {
        let grace = if matches!(mode.as_str(), "tree" | "unresponsive" | "regroup") {
            Duration::ZERO
        } else {
            LIMIT
        };
        let code = supervisor::worker(fixture(&mode), grace);
        std::process::exit(code.into());
    }
    let (code, log) = invoke(vec![worker("noisy")], LIMIT);
    assert_eq!(code, ExitCode::from(23));
    assert!(log.len() > 256 * 1024 && log.ends_with("E02\n"));
    assert!(!log.contains("opaque-marker"));
    let (_, log) = invoke(vec![worker("echo")], LIMIT);
    assert!(log.contains("[redacted]"));
    assert!(!log.contains("opaque-marker"));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-002"))]
fn refuses_overlapping_variables() {
    let (code, log) = invoke(vec![worker("ready"), worker("ready")], LIMIT);
    assert_eq!(code, ExitCode::FAILURE);
    assert!(log.contains("duplicate service variable"));
    assert_eq!(log.matches("E02").count(), 2);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-003"))]
fn deadline_and_early_exit() {
    let (code, log) = invoke(vec![worker("silent")], Duration::ZERO);
    assert_eq!(code, ExitCode::FAILURE);
    assert!(log.contains("deadline"));
    let (code, log) = invoke(vec![worker("silent"), worker("fail")], LIMIT);
    assert_eq!(code, ExitCode::FAILURE);
    assert!(!log.contains("deadline"));
    assert_eq!(log.matches("E01").count(), 1);
}

struct Probe(PathBuf, UnixListener);

impl Probe {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("probe-{}-{tag}", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        Self(path, listener)
    }

    fn accept(&self) -> UnixStream {
        let listener = self.1.try_clone().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(listener.accept());
        });
        let stream = rx.recv_timeout(LIMIT).unwrap().unwrap().0;
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        stream
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-001"))]
fn concurrent_start() {
    let probe = Probe::new("parallel");
    let workers = ["VALUE", "OTHER"].map(|key| {
        let mut command = worker("slow");
        command.env("KEY", key).env("PROBE", &probe.0);
        command
    });
    let runner = thread::spawn(move || invoke(workers.into(), LIMIT));
    let mut first = probe.accept();
    let mut second = probe.accept();
    second.write_all(&[1]).unwrap();
    first.write_all(&[1]).unwrap();
    assert_eq!(runner.join().unwrap().0, ExitCode::from(23));
    assert_eq!(first.read(&mut [0]).unwrap(), 0);
    assert_eq!(second.read(&mut [0]).unwrap(), 0);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-004"))]
fn hard_kill_closes_both_connections() {
    if let Some(path) = std::env::var_os("RUNNER_PROBE") {
        let mut command = worker("tree");
        command.env("PROBE", path);
        let mut run = Run::new();
        run.prepare(vec![command], LIMIT).unwrap();
        let _ = run.execute(
            fixture("grandchild").env("PROBE", std::env::var_os("COMMAND_PROBE").unwrap()),
        );
        panic!("command ended before kill");
    }
    let probe = Probe::new("kill");
    let command = Probe::new("command");
    let mut runner = reexec("tests::hard_kill_closes_both_connections")
        .env("RUNNER_PROBE", &probe.0)
        .env("COMMAND_PROBE", &command.0)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut service = probe.accept();
    let mut grandchild = probe.accept();
    let _command = command.accept();
    runner.kill().unwrap();
    runner.wait().unwrap();
    assert_eq!(service.read(&mut [0]).unwrap(), 0);
    assert_eq!(grandchild.read(&mut [0]).unwrap(), 0);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-008"))]
fn exhaustive_service_outcomes() {
    for count in 1..=3 {
        for failures in 0_u32..1 << count {
            let probe = Probe::new("outcomes");
            let workers = (0..count)
                .map(|id| {
                    let mode = if failures & (1 << id) == 0 {
                        "ready"
                    } else {
                        "fail"
                    };
                    let mut command = worker(mode);
                    command.env("KEY", format!("K{id}")).env("PROBE", &probe.0);
                    command
                })
                .collect();
            let mut run = Run::new();
            let result = run.prepare(workers, LIMIT);
            assert_eq!(result.is_ok(), failures == 0);
            let mut log = Vec::new();
            run.finish(Err("stop"), &mut log);
            let log = String::from_utf8(log).unwrap();
            for id in 0..count {
                let expected = usize::from(failures & (1 << id) != 0);
                assert_eq!(log.matches(&format!("service {id}:")).count(), expected);
                assert_eq!(probe.accept().read(&mut [0]).unwrap(), 0);
            }
            assert_eq!(log.matches("E01").count(), failures.count_ones() as usize);
            assert_eq!(
                log.matches("E02").count(),
                count - failures.count_ones() as usize
            );
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-009"))]
fn forwards_termination() {
    if let Some(path) = std::env::var_os("SIGNAL_PROBE") {
        let mut run = Run::new();
        let _signals = signals::Subscription::install(run.tx.clone()).unwrap();
        run.prepare(vec![worker("ready")], LIMIT).unwrap();
        let status = run.execute(fixture("block").env("PROBE", path));
        let code = run.finish(status, &mut Vec::new());
        let signal: u8 = std::env::var("FORWARD_SIGNAL").unwrap().parse().unwrap();
        assert_eq!(code, ExitCode::from(128 + signal));
    } else {
        for signal in [15, 2] {
            let probe = Probe::new("signal");
            let mut runner = reexec("tests::forwards_termination")
                .process_group(0)
                .env("SIGNAL_PROBE", &probe.0)
                .env("FORWARD_SIGNAL", signal.to_string())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let _connected = probe.accept();
            process::signal_group(runner.id() as i32, signal);
            assert!(runner.wait().unwrap().success());
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-005"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-015"))]
fn accepts_exactly_one_packaged_program() {
    use super::package::executable;
    let root = std::env::temp_dir().join(format!("pkg-{}", std::process::id()));
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("one");
    std::fs::write(&program, "").unwrap();
    assert_eq!(executable(&root), Some(program.clone()));
    std::fs::write(bin.join(".one-wrapped"), "").unwrap();
    assert_eq!(executable(&root), Some(program.clone()));
    assert_eq!(executable(&program), Some(program.clone()));
    std::fs::write(bin.join("two"), "").unwrap();
    assert_eq!(executable(&root), None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-015"))]
fn symlink_preserves_program_name() {
    let root = std::env::temp_dir().join(format!("alias-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let program = std::env::current_exe().unwrap();
    let link = root.join("alias");
    std::os::unix::fs::symlink(&program, &link).unwrap();
    assert_eq!(
        supervisor_command(&link).unwrap().get_args().last(),
        Some(link.as_os_str())
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-008"))]
fn simultaneous_invalid_announcements() {
    let (code, log) = invoke(vec![worker("invalid"), worker("invalid")], LIMIT);
    assert_eq!(code, ExitCode::FAILURE);
    for id in 0..2 {
        assert_eq!(
            log.matches(&format!("service {id}: invalid readiness line"))
                .count(),
            1
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-009"))]
fn signal_cancels_silent_start() {
    if let Some(path) = std::env::var_os("START_PROBE") {
        let mut run = Run::new();
        let _signals = signals::Subscription::install(run.tx.clone()).unwrap();
        let mut silent = worker("silent");
        silent.env("PROBE", path);
        let result = run.prepare(vec![silent], LIMIT);
        let code = run.finish(result.map(|_| ExitStatus::from_raw(0)), &mut Vec::new());
        assert_eq!(code, ExitCode::from(143));
    } else {
        let probe = Probe::new("start");
        let mut runner = reexec("tests::signal_cancels_silent_start")
            .process_group(0)
            .env("START_PROBE", &probe.0)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut service = probe.accept();
        process::signal_group(runner.id() as i32, 15);
        assert!(runner.wait().unwrap().success());
        assert_eq!(service.read(&mut [0]).unwrap(), 0);
    }
}

#[derive(Clone, Default)]
struct Member(std::cell::Cell<u8>);

impl Stop for Member {
    fn stop(&self) {
        self.0.set(self.0.get() + 1);
    }
}

// Services are numbered in start order. Each may announce once and fail
// once (even after announcement). A stop, signal and command exit can each
// occur once. Late events must not restart a group or duplicate a report.
#[derive(Clone, Copy, Default)]
struct Model {
    total: usize,
    started: usize,
    ready: u8,
    failed: u8,
    stop: bool,
    signal: bool,
    command_started: bool,
    done: bool,
    canceled: bool,
}

impl Model {
    fn closed(self) -> bool {
        self.stop || self.canceled || self.done || self.failed != 0
    }

    fn running(self) -> bool {
        !self.closed() && self.ready == (1 << self.total) - 1
    }

    fn explore(self, group: Group<Member>) {
        assert_eq!(group.can_execute(), self.running());
        assert_eq!(group.members.len(), self.started);
        for member in &group.members {
            assert_eq!(member.0.get(), self.closed() as u8);
        }
        assert!(
            group.errors().eq((0..self.started)
                .filter(|id| self.failed & (1 << id) != 0)
                .map(|id| (id, "first")))
        );

        if !self.closed() && self.started < self.total {
            let mut next = group.clone();
            next.start(Member::default());
            Self {
                started: self.started + 1,
                ..self
            }
            .explore(next);
        }
        for id in 0..self.started {
            let bit = 1 << id;
            if self.failed & bit != 0 {
                continue;
            }
            if self.ready & bit == 0 {
                let mut next = group.clone();
                next.ready();
                Self {
                    ready: self.ready | bit,
                    command_started: !self.closed() && self.ready | bit == (1 << self.total) - 1,
                    ..self
                }
                .explore(next);
            }
            let mut next = group.clone();
            next.fail(id, "first");
            next.fail(id, "again");
            Self {
                failed: self.failed | bit,
                ..self
            }
            .explore(next);
        }
        if !self.signal {
            let mut next = group.clone();
            let mut forwarded = false;
            next.signal(|| forwarded = true);
            assert_eq!(forwarded, self.running());
            Self {
                signal: true,
                canceled: !self.running(),
                ..self
            }
            .explore(next);
        }
        if self.command_started && !self.done {
            let mut next = group.clone();
            next.stop();
            Self { done: true, ..self }.explore(next);
        }
        if !self.stop {
            let mut next = group;
            next.stop();
            Self { stop: true, ..self }.explore(next);
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-008"))]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-009"))]
fn exhaustive_event_orders() {
    for total in 1..=3 {
        let mut group = Group::new();
        group.expect(total);
        Model {
            total,
            ..Model::default()
        }
        .explore(group);
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-002"))]
fn rejected_variables_stay_private() {
    let (code, log) = invoke(vec![worker("bad-name")], LIMIT);
    assert_eq!(code, ExitCode::FAILURE);
    assert!(log.contains("invalid readiness line"));
    assert!(!log.contains("opaque-marker"));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-010"))]
fn redacts_invalid_values_in_place() {
    for mode in ["nested", "broken"] {
        let (_, log) = invoke(vec![worker(mode)], LIMIT);
        assert!(log.contains("E03 [redacted] E04"));
        assert!(!log.contains("opaque-marker"));
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-011"))]
fn explains_stop_failures() {
    let (code, log) = invoke(vec![worker("unclean")], LIMIT);
    assert_eq!(code, ExitCode::from(23));
    assert!(log.contains("non-zero"));
    let probe = Probe::new("timeout");
    let mut command = worker("unresponsive");
    command.env("PROBE", &probe.0);
    let (_, log) = invoke(vec![command], LIMIT);
    assert!(log.contains("stop deadline"));
}

fn bounded_finish(run: Run, success: bool) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let code = run.finish(Ok(ExitStatus::from_raw(0)), &mut Vec::new());
        let _ = tx.send(code);
    });
    assert_eq!(
        rx.recv_timeout(LIMIT).unwrap() == ExitCode::SUCCESS,
        success
    );
}

#[cfg(target_os = "linux")]
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-012"))]
fn escaped_session_cannot_hold_runner() {
    let probe = Probe::new("session");
    let mut command = worker("escape");
    command.env("PROBE", &probe.0);
    let mut run = Run::new();
    run.prepare(vec![command], LIMIT).unwrap();
    let mut leader = probe.accept();
    let mut detached = probe.accept();
    bounded_finish(run, true);
    assert_eq!(leader.read(&mut [0]).unwrap(), 0);
    assert_eq!(detached.read(&mut [0]).unwrap(), 0);
}

#[cfg(target_os = "linux")]
#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-013"))]
fn killed_supervisor_cannot_leave_service() {
    let probe = Probe::new("supervisor");
    let mut command = worker("unresponsive");
    command.env("PROBE", &probe.0);
    let mut run = Run::new();
    run.prepare(vec![command], LIMIT).unwrap();
    let mut leader = probe.accept();
    run.services.members[0].worker.kill().unwrap();
    // Observe supervisor loss before asking the runner to stop the service.
    assert!(matches!(run.rx.recv_timeout(LIMIT), Ok(Event::Gone(0))));
    bounded_finish(run, false);
    assert_eq!(leader.read(&mut [0]).unwrap(), 0);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-014"))]
fn stopped_command_explains_terminal_limit() {
    let mut run = Run::new();
    let result = run.execute(&mut fixture("stopped"));
    let mut log = Vec::new();
    assert_eq!(run.finish(result, &mut log), ExitCode::FAILURE);
    assert!(String::from_utf8(log).unwrap().contains("terminal input"));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-016"))]
fn observing_exit_keeps_leader_waitable() {
    let mut child = fixture("command")
        .env("VALUE", "opaque-marker")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    assert!(process::exited(pid, false).unwrap());
    assert!(process::exited(pid, true).unwrap());
    process::signal_group(pid, 9);
    assert_eq!(child.wait().unwrap().code(), Some(23));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-010"))]
fn overlapping_and_escaped_values() {
    let mut private = Vec::new();
    let input = b"{!,\"K\":[\"a\\u0062\",\"bc\"]}\n";
    assert!(protocol::read(&mut &input[..], &mut private).is_err());
    assert_eq!(
        protocol::redact("E03 abc E04", &private),
        "E03 [redacted] E04"
    );
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-013"))]
fn supervisor_exit_wakes_reader_with_an_open_peer() {
    let (tx, rx) = mpsc::channel();
    let pair = UnixStream::pair().unwrap();
    let held = pair.1.try_clone().unwrap();
    let mut command = fixture("command");
    command.env("VALUE", "opaque-marker");
    let mut service = Service::start_on(command, 0, tx, pair).unwrap();
    let ready = rx.recv_timeout(LIMIT);
    let gone = rx.recv_timeout(LIMIT);
    drop(held);
    assert!(matches!(ready, Ok(Event::Ready(0, Err(protocol::EOF)))));
    assert!(matches!(gone, Ok(Event::Gone(0))));
    assert!(service.finish(&mut Vec::new()).is_err());
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-017"))]
fn service_leaving_its_group_cannot_hold_runner() {
    let probe = Probe::new("regroup");
    let mut command = worker("regroup");
    command.env("PROBE", &probe.0);
    let mut run = Run::new();
    run.prepare(vec![command], LIMIT).unwrap();
    let mut leader = probe.accept();
    let mut pid = [0; 4];
    leader.read_exact(&mut pid).unwrap();
    bounded_finish(run, false);
    assert_eq!(leader.read(&mut [0]).unwrap(), 0);
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: signal zero only checks whether the fixture still exists.
    assert_eq!(unsafe { kill(i32::from_ne_bytes(pid), 0) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(3)); // ESRCH on Linux and macOS
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-018"))]
#[should_panic(expected = "bloomery-test-service requires Linux or macOS")]
fn rejects_unsupported_system() {
    require_supported_os("freebsd");
}

fn check_escaped_log(prefix: &str, valid: bool) {
    let raw = r#"a\"b\\c\nd\u0065"#;
    let encoded = r#"a\"b\\c\nde"#;
    let decoded = "a\"b\\c\nde";
    check_spellings(prefix, valid, raw, encoded, decoded);

    // Compose every pair of escape spellings against independent expected text.
    let escapes = [
        (r#"\""#, r#"\""#, "\""),
        (r"\\", r"\\", "\\"),
        (r"\n", r"\n", "\n"),
        (r"\u0022", r#"\""#, "\""),
        (r"\u0065", "e", "e"),
        (r"\/", "/", "/"),
    ];
    for (a, b, c) in escapes {
        for (x, y, z) in escapes {
            check_spellings(
                prefix,
                valid,
                &format!("a{a}b{x}c"),
                &format!("a{b}b{y}c"),
                &format!("a{c}b{z}c"),
            );
        }
    }
}

fn check_spellings(prefix: &str, valid: bool, raw: &str, encoded: &str, decoded: &str) {
    let line = format!("{prefix}\"K\":\"{raw}\"}}\n");
    let mut private = Vec::new();
    assert_eq!(
        protocol::read(&mut line.as_bytes(), &mut private).is_ok(),
        valid
    );
    let log = format!("{line}E03 {encoded} E04 {decoded} E05");
    let masked = protocol::redact(&log, &private);
    assert!(masked.ends_with("\"[redacted]\"}\nE03 [redacted] E04 [redacted] E05"));
    if valid {
        assert!(masked.starts_with("{\"K\":"));
    }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-010"))]
fn escaped_announcement_in_log() {
    check_escaped_log("{", true);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SERVICE-010"))]
fn escaped_value_after_syntax_error() {
    check_escaped_log("{!,", false);
}
