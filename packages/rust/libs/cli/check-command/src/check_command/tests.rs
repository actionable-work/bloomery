mod command;
mod execution;
mod health;
pub(crate) mod nix_cli;
mod progress;
mod retrieval;

mod push {
    use super::super::test_support::{fixture, subprocess::NixFixture};
    use bloomery_check_selection::push::upload;
    use bloomery_check_support::{
        client::PushBudget,
        interrupt::{CancellationToken, InterruptFlag},
    };
    use bloomery_model::config::CachePaths;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    fn token() -> CancellationToken {
        CancellationToken::new(InterruptFlag::new())
    }
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-004"))]
    fn args_batches_preserve_every_path() {
        let (root, _) = fixture(true);
        let mut script = NixFixture::new(&root);
        let paths: Vec<_> = (0..129).map(|i| format!("/nix/store/{i}")).collect();
        script.expect(&paths[..128], "");
        script.expect(&paths[128..], "");
        let argv = [NixFixture::executable().display().to_string()];
        upload(
            &root,
            &argv,
            CachePaths::Args,
            &paths,
            &PushBudget::new(Duration::from_secs(5), token()),
        )
        .unwrap();
        script.verify().unwrap();
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-007"))]
    fn timeout_kills_the_client_group_with_blocked_stdin() {
        assert_group_stopped(false);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-PUSH-008"))]
    fn interrupt_kills_the_client_group_with_blocked_stdin() {
        assert_group_stopped(true);
    }

    fn assert_group_stopped(interrupt: bool) {
        let (root, _) = fixture(true);
        let mut script = NixFixture::new(&root);
        let call = script.expect(&[], "");
        fs::write(call.join("block"), "").unwrap();
        fs::write(call.join("hold-pipes"), "").unwrap();
        let argv = [NixFixture::executable().display().to_string()];
        let cancel = token();
        let timeout = if interrupt {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(300)
        };
        let paths = ["x".repeat(2_000_000)];
        let start = Instant::now();
        let budget = PushBudget::new(timeout, cancel.clone());
        let worker =
            std::thread::spawn(move || upload(&root, &argv, CachePaths::Stdin, &paths, &budget));
        while !call.join("blocked").exists() {
            assert!(start.elapsed() < timeout);
            std::thread::yield_now();
        }
        let lock = fs::File::open(call.join("holder-lock")).unwrap();
        assert!(lock.try_lock().is_err());
        let stop = if interrupt {
            cancel.cancel();
            Instant::now()
        } else {
            start + timeout
        };
        let error = worker.join().unwrap().unwrap_err();
        assert_eq!(error, if interrupt { "canceled" } else { "timed out" });
        assert!(Instant::now() >= stop);
        while lock.try_lock().is_err() {
            assert!(
                stop.elapsed() < Duration::from_millis(250),
                "orphaned descendant"
            );
            std::thread::yield_now();
        }
        assert!(stop.elapsed() < Duration::from_millis(250));
        script.verify().unwrap();
    }
}
