use super::RunAdmission;
use bloomery_daemon::log::{Decision, DecisionEvent, Reason, Recording};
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
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-023"))]
fn each_batch_holds_a_fresh_build_lease_and_passes_its_granted_jobs() {
    use crate::check_command::catalog::{
        BatchOptions, BuilderOutput, CheckPlan, NixBackend, builder_output,
    };
    use crate::check_command::interrupt::{CancellationToken, InterruptFlag};
    use crate::check_command::progress::ProgressSink;
    use crate::check_command::test_support::fixture;
    use crate::check_command::test_support::subprocess::NixFixture;
    use crate::check_command::tests::nix_cli::build_args;

    let names = (0..15)
        .map(|i| format!("/nix/store/root-{i}.drv"))
        .collect::<Vec<_>>();
    let drvs = names.iter().map(String::as_str).collect::<Vec<_>>();
    let path = std::env::temp_dir().join(format!("bcb-{}.sock", std::process::id()));
    let listener = Listener::bind(&path).expect("bind");
    let (log, shutdown) = (Recording::default(), Shutdown::new());
    let server = {
        let (log, shutdown) = (log.clone(), shutdown.clone());
        // The machine has one job slot; the run allows five per batch.
        let config = DaemonConfig {
            max_build_jobs: 1,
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
    let config = script.expect(&["config".into(), "show".into(), "cores".into()], "");
    std::fs::write(config.join("status"), "1").unwrap();
    for (index, chunk) in [&drvs[..9], &drvs[9..12], &drvs[12..]]
        .into_iter()
        .enumerate()
    {
        let call = script.expect(&build_args(chunk, false, false, Some("1")), "");
        let drv = chunk[0];
        let mut output = format!(
            r#"@nix {{"action":"start","id":1,"type":105,"fields":["{drv}"]}}
@nix {{"action":"result","id":1,"type":101,"fields":["wave {index}"]}}
@nix {{"action":"stop","id":1}}
"#
        );
        if index == 0 {
            output.push_str(&format!("error: Cannot build '{drv}'.\n"));
            std::fs::write(call.join("status"), "1").unwrap();
        }
        std::fs::write(call.join("stderr"), output).unwrap();
    }
    let mut recursive = vec!["derivation".into(), "show".into(), "--recursive".into()];
    recursive.extend(names.clone());
    script.expect(&recursive, "{}");
    let options = ClientOptions::new(path.clone(), run_identity(&root));
    let admission = Admission::new(options, Arc::new(|message: &str| panic!("{message}")));
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), Some(5)));
    let (sender, _receiver) = std::sync::mpsc::channel();
    let progress = ProgressSink::new(sender, false).with_run_start(Instant::now());
    let plans = drvs
        .iter()
        .map(|&drv| CheckPlan {
            nested_tests: Default::default(),
            runs_ignored: Default::default(),
            evidence: Default::default(),
            cutoff: None,
            attribute: "one".into(),
            derivation: Some(drv.into()),
            eval_error: None,
            outputs: vec!["/nix/store/shared-out".into()],
        })
        .collect::<Vec<_>>();

    let result = backend.realize_batch(
        &root,
        &plans,
        BatchOptions {
            unbuilt: None,
            fail_fast: false,
            rebuild: false,
        },
        &root.join("batch.log"),
        CancellationToken::new(InterruptFlag::new()),
        &progress,
    );
    assert!(result.operational_error.is_none(), "{result:?}");
    assert!(result.failures.contains_key(drvs[0]));
    assert_eq!(result.successful_batches.len(), 6);
    let retained = std::fs::read_to_string(root.join("batch.log")).unwrap();
    for (index, drv) in [drvs[0], drvs[9], drvs[12]].into_iter().enumerate() {
        let BuilderOutput::Captured(text) = builder_output(retained.as_bytes(), drv) else {
            panic!("missing builder output for {drv}");
        };
        assert_eq!(text, format!("wave {index}\n"));
    }
    script.verify().expect("each invocation used its grant");
    admission.close();
    // The daemon logs the last release on its own thread; stop it only after.
    let deadline = Instant::now() + Duration::from_secs(10);
    while log
        .events()
        .iter()
        .filter(|event| event.decision == Decision::Released)
        .count()
        < 3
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
    let grants = decisions
        .into_iter()
        .filter(|(d, _)| matches!(d, Decision::Admitted | Decision::Released))
        .collect::<Vec<_>>();
    assert_eq!(
        grants,
        [(Decision::Admitted, Some(1)), (Decision::Released, Some(1))].repeat(3)
    );
}

/// The catalog evaluation lease the canceled acquisitions ask for.
const CATALOG_EVAL: LeaseRequest = LeaseRequest::Eval {
    eval: EvalKind::Catalog,
};

/// Start a daemon on `path` and hand back its log, shutdown handle, and join
/// handle. The caller requests shutdown and joins after its assertions.
fn start(
    path: &Path,
    config: DaemonConfig,
) -> (
    Recording,
    Shutdown,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    let listener = Listener::bind(path).expect("bind");
    let (log, shutdown) = (Recording::default(), Shutdown::new());
    let handle = {
        let (log, shutdown) = (log.clone(), shutdown.clone());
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
    (log, shutdown, handle)
}

/// Wait until the daemon has logged `count` decisions of one kind, and no
/// more. The daemon logs asynchronously, so tests block on its log instead of
/// sleeping.
fn await_decisions(log: &Recording, decision: Decision, reason: Reason, count: usize) {
    let logged = log.await_events(|events| {
        let logged = matching(events, decision, reason);
        (logged >= count).then_some(logged)
    });
    assert_eq!(logged, count, "{decision:?} {reason:?}");
}

fn decision_count(log: &Recording, decision: Decision, reason: Reason) -> usize {
    matching(&log.events(), decision, reason)
}

fn matching(events: &[DecisionEvent], decision: Decision, reason: Reason) -> usize {
    events
        .iter()
        .filter(|event| event.decision == decision && event.reason == reason)
        .count()
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-018"))]
fn a_canceled_queued_catalog_acquisition_gives_up_without_starting_discovery() {
    use crate::check_command::catalog::NixBackend;
    use crate::check_command::interrupt::{CancellationToken, InterruptFlag};
    use crate::check_command::test_support::fixture;
    use crate::check_command::test_support::subprocess::NixFixture;

    let path = std::env::temp_dir().join(format!("bcd-canceled-{}.sock", std::process::id()));
    // One eval unit: the holder's lease queues every other catalog acquisition.
    let (log, shutdown, server) = start(
        &path,
        DaemonConfig {
            max_eval_units: 1,
            ..DaemonConfig::default()
        },
    );
    let holder = Admission::new(
        ClientOptions::new(path.clone(), "/work holder".to_owned()),
        Arc::new(|message: &str| panic!("{message}")),
    );
    let held = holder.acquire(CATALOG_EVAL, &|| false).expect("admitted");
    assert!(held.admitted());

    let (root, _) = fixture(true);
    // No scripted call: any Nix invocation would fail verification.
    let script = NixFixture::new(&root);
    let waiter = Admission::new(
        ClientOptions::new(path.clone(), "/work waiter".to_owned()),
        Arc::new(|message: &str| panic!("{message}")),
    );
    let backend = script
        .backend()
        .with_leases(Leases::new(waiter.clone(), None));
    let cancellation = CancellationToken::new(InterruptFlag::new());
    let token = cancellation.clone();
    let waiter_thread = std::thread::spawn(move || backend.catalog(&root, "x86_64-linux", token));
    await_decisions(&log, Decision::Queued, Reason::CapacityExhausted, 1);
    cancellation.cancel();
    assert_eq!(
        waiter_thread.join().expect("waiter").unwrap_err(),
        "catalog canceled"
    );
    // The canceled acquisition started no Nix discovery and holds no grant.
    script.verify().expect("no discovery ran");
    assert_eq!(
        decision_count(&log, Decision::Admitted, Reason::Capacity),
        1
    );

    // Freeing capacity lets the daemon grant the abandoned request; the client
    // releases that late grant at once, so nothing leaks and the queue drains.
    drop(held);
    await_decisions(&log, Decision::Admitted, Reason::Capacity, 2);
    await_decisions(&log, Decision::Released, Reason::ClientRelease, 2);
    assert_eq!(
        decision_count(&log, Decision::Reclaimed, Reason::Disconnected),
        0
    );
    // The drained queue and the released lease serve a fresh acquisition at once.
    let fresh = waiter.acquire(CATALOG_EVAL, &|| false).expect("admitted");
    assert!(fresh.admitted());
    drop(fresh);
    holder.close();
    waiter.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-019"))]
fn a_catalog_grant_racing_its_cancellation_is_released() {
    use crate::check_command::catalog::{NixBackend, SystemCatalog};
    use crate::check_command::interrupt::{CancellationToken, InterruptFlag};
    use crate::check_command::test_support::fixture;
    use crate::check_command::test_support::subprocess::NixFixture;
    use crate::check_command::tests::nix_cli::discover_calls;

    let path = std::env::temp_dir().join(format!("bcd-race-{}.sock", std::process::id()));
    let (log, shutdown, server) = start(
        &path,
        DaemonConfig {
            max_eval_units: 1,
            ..DaemonConfig::default()
        },
    );
    let holder = Admission::new(
        ClientOptions::new(path.clone(), "/work holder".to_owned()),
        Arc::new(|message: &str| panic!("{message}")),
    );
    let held = holder.acquire(CATALOG_EVAL, &|| false).expect("admitted");
    assert!(held.admitted());

    let (root, _) = fixture(true);
    // The discovery script covers the acquisition that wins the race; a
    // canceled one never reaches Nix.
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["a"]);
    let waiter = Admission::new(
        ClientOptions::new(path.clone(), "/work waiter".to_owned()),
        Arc::new(|message: &str| panic!("{message}")),
    );
    let backend = script
        .backend()
        .with_leases(Leases::new(waiter.clone(), None));
    let cancellation = CancellationToken::new(InterruptFlag::new());
    let token = cancellation.clone();
    let waiter_thread = std::thread::spawn(move || backend.catalog(&root, "x86_64-linux", token));
    await_decisions(&log, Decision::Queued, Reason::CapacityExhausted, 1);
    // Cancel and free the capacity at the same time: either the caller gives
    // up first or the grant lands first, and neither outcome leaks a lease.
    let canceller = std::thread::spawn(move || cancellation.cancel());
    drop(held);
    canceller.join().expect("canceller");
    match waiter_thread.join().expect("waiter") {
        Ok(catalog) => {
            assert_eq!(
                catalog,
                SystemCatalog {
                    attributes: vec!["a".to_owned()],
                    recorded: None,
                }
            );
            script.verify().expect("discovery ran once");
        }
        Err(message) => assert_eq!(message, "catalog canceled"),
    }
    // Whoever won, the grant was released by the client and nothing leaked.
    await_decisions(&log, Decision::Admitted, Reason::Capacity, 2);
    await_decisions(&log, Decision::Released, Reason::ClientRelease, 2);
    assert_eq!(
        decision_count(&log, Decision::Reclaimed, Reason::Disconnected),
        0
    );
    let fresh = waiter.acquire(CATALOG_EVAL, &|| false).expect("admitted");
    assert!(fresh.admitted());
    drop(fresh);
    holder.close();
    waiter.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-002"))]
fn an_uncanceled_catalog_acquisition_admits_and_releases_as_before() {
    use crate::check_command::catalog::{NixBackend, SystemCatalog};
    use crate::check_command::interrupt::{CancellationToken, InterruptFlag};
    use crate::check_command::test_support::fixture;
    use crate::check_command::test_support::subprocess::NixFixture;
    use crate::check_command::tests::nix_cli::discover_calls;
    use bloomery_daemon::protocol::LeaseKind;

    let path = std::env::temp_dir().join(format!("bcd-plain-{}.sock", std::process::id()));
    let (log, shutdown, server) = start(&path, DaemonConfig::default());
    let admission = Admission::new(
        ClientOptions::new(path.clone(), "/work run".to_owned()),
        Arc::new(|message: &str| panic!("{message}")),
    );
    let (root, _) = fixture(true);
    let mut script = NixFixture::new(&root);
    discover_calls(&mut script, "x86_64-linux", &["a"]);
    let backend = script
        .backend()
        .with_leases(Leases::new(admission.clone(), None));
    let catalog = backend
        .catalog(
            &root,
            "x86_64-linux",
            CancellationToken::new(InterruptFlag::new()),
        )
        .expect("catalog");
    assert_eq!(
        catalog,
        SystemCatalog {
            attributes: vec!["a".to_owned()],
            recorded: None,
        }
    );
    script.verify().expect("discovery ran once");
    // The catalog evaluation was admitted with its kind and weight, and
    // released when the acquisition ended.
    await_decisions(&log, Decision::Admitted, Reason::Capacity, 1);
    await_decisions(&log, Decision::Released, Reason::ClientRelease, 1);
    let events = log.events();
    let admitted = events
        .iter()
        .find(|event| event.decision == Decision::Admitted)
        .expect("admission");
    assert_eq!(admitted.lease_kind, Some(LeaseKind::Eval));
    assert_eq!(admitted.units, Some(1));
    admission.close();
    shutdown.request();
    server.join().expect("serve thread").expect("serve");
}
