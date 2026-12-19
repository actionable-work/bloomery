use super::RunAdmission;
use bloomery_daemon::log::{Decision, Reason, Recording};
use bloomery_daemon::protocol::{EvalKind, LeaseRequest};
use bloomery_daemon::{DaemonConfig, Listener, Shutdown, serve};
use bloomery_daemon_client::discovery::run_identity;
use bloomery_daemon_client::{Admission, ClientOptions, Leases};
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
        std::thread::spawn(move || {
            serve(
                listener,
                &config,
                &shutdown,
                Box::new(log),
                Box::new(bloomery_daemon::pressure::NoPressure),
            )
        })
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

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-003"))]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-010"))]
fn each_batch_holds_a_fresh_build_lease_and_passes_its_granted_jobs() {
    use crate::check_command::catalog::{BatchOptions, CheckPlan, NixBackend};
    use crate::check_command::interrupt::{CancellationToken, InterruptFlag};
    use crate::check_command::progress::ProgressSink;
    use crate::check_command::test_support::fixture;
    use crate::check_command::test_support::subprocess::NixFixture;
    use crate::check_command::tests::nix_cli::build_args;

    const DRV: &str = "/nix/store/shared.drv";
    let path = std::env::temp_dir().join(format!("bcb-{}.sock", std::process::id()));
    let listener = Listener::bind(&path).expect("bind");
    let (log, shutdown) = (Recording::default(), Shutdown::new());
    let server = {
        let (log, shutdown) = (log.clone(), shutdown.clone());
        // The machine has two job slots; the run asks for five per batch.
        let config = DaemonConfig {
            max_build_jobs: 2,
            ..DaemonConfig::default()
        };
        std::thread::spawn(move || {
            serve(
                listener,
                &config,
                &shutdown,
                Box::new(log),
                Box::new(bloomery_daemon::pressure::NoPressure),
            )
        })
    };
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    for _ in 0..2 {
        script.expect(&build_args(&[DRV], false, false, Some("2")), "");
    }
    let options = ClientOptions::new(path.clone(), run_identity(&root));
    let admission = Admission::new(options, Arc::new(|message: &str| panic!("{message}")));
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), Some(5)));
    let (sender, _receiver) = std::sync::mpsc::channel();
    let progress = ProgressSink::new(sender, false).with_run_start(Instant::now());
    let plans = [CheckPlan {
        cutoff: None,
        attribute: "one".into(),
        derivation: Some(DRV.into()),
        eval_error: None,
        outputs: vec!["/nix/store/shared-out".into()],
    }];
    for batch in 0..2 {
        let result = backend.realize_batch(
            &root,
            &plans,
            BatchOptions {
                fail_fast: false,
                rebuild: false,
            },
            &root.join(format!("batch-{batch}.log")),
            CancellationToken::new(InterruptFlag::new()),
            &progress,
        );
        assert!(result.operational_error.is_none(), "{result:?}");
    }
    script
        .verify()
        .expect("both batches passed the granted --max-jobs 2");
    admission.close();
    // The daemon logs the last release on its own thread; stop it only after.
    let deadline = Instant::now() + Duration::from_secs(10);
    while log
        .events()
        .iter()
        .filter(|event| event.decision == Decision::Released)
        .count()
        < 2
    {
        assert!(Instant::now() < deadline, "the last release never arrived");
        std::thread::sleep(Duration::from_millis(2));
    }
    shutdown.request();
    server.join().expect("serve thread").expect("serve");

    let events = log.events();
    let decisions = events
        .iter()
        .filter(|event| event.lease_kind.is_some() || event.decision == Decision::Released)
        .map(|event| (event.decision, event.slots))
        .collect::<Vec<_>>();
    // Each batch acquires before it submits and releases when it completes.
    assert_eq!(
        decisions,
        [
            (Decision::Admitted, Some(2)),
            (Decision::Released, Some(2)),
            (Decision::Admitted, Some(2)),
            (Decision::Released, Some(2)),
        ]
    );
}
