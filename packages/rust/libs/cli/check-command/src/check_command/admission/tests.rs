use super::{RunAdmission, run_identity};
use bloomery_daemon::log::{Decision, Reason, Recording};
use bloomery_daemon::protocol::{EvalKind, LeaseRequest};
use bloomery_daemon::{DaemonConfig, Listener, Shutdown, serve};
use bloomery_daemon_client::{Admission, ClientOptions};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-008"))]
fn a_run_registers_at_start_and_releases_everything_when_it_ends() {
    let path = std::env::temp_dir().join(format!("bcc-{}.sock", std::process::id()));
    let listener = Listener::bind(&path).expect("bind");
    let (log, shutdown) = (Recording::default(), Shutdown::new());
    let server = {
        let (log, shutdown) = (log.clone(), shutdown.clone());
        let config = DaemonConfig::default();
        std::thread::spawn(move || serve(listener, &config, &shutdown, Box::new(log)))
    };
    let identity = run_identity(Path::new("/work/space"));
    assert!(identity.starts_with("/work/space run-"), "{identity}");
    let options = ClientOptions::new(path.clone(), identity.clone());
    let admission = Admission::new(options, Arc::new(|message: &str| panic!("{message}")));
    let run = RunAdmission::with(admission, true);
    let lease = LeaseRequest::Eval {
        eval: EvalKind::Catalog,
    };
    // A permit still alive when the run ends is released by the lifecycle.
    let permit = run.handle().acquire(lease, &|| false).expect("admitted");
    assert!(permit.admitted());
    drop(run);
    let deadline = Instant::now() + Duration::from_secs(10);
    let released = loop {
        let events = log.events();
        if let Some(event) = events
            .iter()
            .find(|event| event.decision == Decision::Released)
        {
            break event.clone();
        }
        assert!(Instant::now() < deadline, "the lease was never released");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(released.reason, Reason::ClientRelease);
    assert_eq!(released.identity.as_deref(), Some(identity.as_str()));
    drop(permit);
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}
