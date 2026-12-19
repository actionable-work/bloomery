use crate::run_args_at;
use bloomery_cli_types::MISSING_FLAKE_MESSAGE;
use bloomery_daemon::protocol::{
    ClientMessage, PROTOCOL, ServerMessage, read_message, write_message,
};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// A fresh directory with no `flake.nix` and no workspace configuration.
fn bare_directory(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bd-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("directory");
    root
}

fn run(root: &std::path::Path, arguments: &[&str]) -> (ExitCode, String) {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_args_at(arguments.iter().copied(), root, &mut stdout, &mut stderr);
    (status, String::from_utf8_lossy(&stderr).into_owned())
}

#[test]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-033"))]
fn daemon_serve_reports_its_own_errors_without_a_flake() {
    let root = bare_directory("config");
    let socket = root.join("d.sock");
    let config = root.join("missing.toml");
    let (status, stderr) = run(
        &root,
        &[
            "bloomery",
            "daemon",
            "serve",
            "--socket",
            socket.to_str().expect("utf-8"),
            "--config",
            config.to_str().expect("utf-8"),
        ],
    );
    assert_eq!(status, ExitCode::from(1));
    assert!(
        stderr.contains("cannot read daemon configuration"),
        "{stderr}"
    );
    assert!(!stderr.contains(MISSING_FLAKE_MESSAGE), "{stderr}");
    assert!(!root.join(".bloomery").exists());
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-032"))]
#[cfg_attr(any(), bloomery("CLI-INTERFACE-COMMANDS-033"))]
fn daemon_serve_answers_clients_and_stops_on_sigterm() {
    let root = bare_directory("serve");
    let socket = root.join("d.sock");
    let server = {
        let (root, socket) = (root.clone(), socket.clone());
        std::thread::spawn(move || {
            let socket = socket.to_str().expect("utf-8").to_owned();
            run(&root, &["bloomery", "daemon", "serve", "--socket", &socket])
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        if let Ok(stream) = UnixStream::connect(&socket) {
            break stream;
        }
        assert!(Instant::now() < deadline, "the daemon never listened");
        std::thread::sleep(Duration::from_millis(5));
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("deadline");
    let hello = ClientMessage::Hello {
        version: PROTOCOL,
        identity: "cli test".to_owned(),
        priority: None,
    };
    write_message(&mut stream, &hello).expect("hello");
    let welcome: ServerMessage = read_message(&mut stream).expect("welcome");
    assert!(matches!(welcome, ServerMessage::Welcome { .. }));

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // Signalling this test process is safe: `daemon serve` installed its
    // SIGTERM handler before the socket appeared, the handler only sets a
    // flag that nothing but `daemon serve` reads, and no other test in this
    // binary serves or installs a SIGTERM handler.
    // SAFETY: kill has no memory preconditions.
    assert_eq!(unsafe { kill(std::process::id() as i32, 15) }, 0);
    let (status, stderr) = server.join().expect("serve thread");
    assert_eq!(status, ExitCode::SUCCESS, "{stderr}");
    assert!(stderr.contains("serving on"), "{stderr}");
    assert!(!socket.exists(), "the socket is removed on shutdown");
    std::fs::remove_dir_all(root).expect("cleanup");
}
