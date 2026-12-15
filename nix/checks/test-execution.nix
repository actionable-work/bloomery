{
  pkgs,
  lib,
}: let
  builders = import ../../lib/builders/default.nix {inherit pkgs lib;};
  build = src: test:
    ((builders.testCrateWith {}) {
      inherit src;
      pkg = {
        name = "runner";
        version = "0.1.0";
        crateName = "runner";
      };
      override = {inherit test;};
      edition = "2021";
    }).overrideAttrs {preCheck = "export NIX_BUILD_CORES=2";};
  failureLog = drv: "${pkgs.testers.testBuildFailure drv}/testBuildFailure.log";
  # The first binary waits for the third, forcing completion out of file order.
  parallelSrc = pkgs.runCommand "parallel-tests" {} ''
    mkdir -p $out/tests/third $out/src
    cat > $out/src/lib.rs <<'RS'
    mod nested {
        #[test]
        fn timed() {
            assert_eq!(option_env!("RUSTC_BOOTSTRAP"), None);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        #[test]
        #[ignore = "fixture"]
        fn skipped() {}
        #[test]
        #[should_panic]
        fn expected() { panic!() }
    }
    RS
    cat > $out/tests/first.rs <<'RS'
    #[test]
    fn first() {
        while !std::path::Path::new("third").exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        println!("stdout-first");
        println!("test misleading ... ok <1.234s>");
        eprintln!("stderr-first");
        panic!("first failure");
    }
    RS
    cat > $out/tests/second.rs <<'RS'
    #[test]
    fn second() {
        assert_eq!(option_env!("RUSTC_BOOTSTRAP"), None);
        std::fs::write("second", "").unwrap();
        panic!("second failure");
    }
    RS
    cat > $out/tests/third/main.rs <<'RS'
    #[test]
    fn third() {
        assert!(std::path::Path::new("second").exists());
        std::fs::write("third", "").unwrap();
    }
    RS
  '';
  parallelLog = failureLog (build parallelSrc {timeoutSeconds = 15;});
  serialSrc = pkgs.runCommand "serial-tests" {} ''
    mkdir -p $out/tests
    cat > $out/tests/first.rs <<'RS'
    #[test]
    fn first() {
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::write("done", "").unwrap();
    }
    RS
    echo '#[test] fn second() { assert!(std::path::Path::new("done").exists()); }' > $out/tests/second.rs
  '';
  serial = build serialSrc {parallelIntegrationTests = false;};
  hang = pkgs.writeText "hang.rs" ''
    #[test]
    fn slow() {
        // Simulate libtest warnings without waiting a minute.
        use std::io::Write;
        let mut out = std::io::stdout();
        writeln!(out, "\ntest finished has been running for over 60 seconds").unwrap();
        writeln!(out, "test finished ... ok <60.008s>").unwrap();
        writeln!(out, r#"test quoted"\path ... ok <1.234s>"#).unwrap();
        writeln!(out, "test slow has been running for over 60 seconds").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
  '';
  timeoutLog = path:
    failureLog (build (pkgs.runCommand "slow-test" {} ''
      install -Dm644 ${hang} "$out/${path}"
    '') {timeoutSeconds = 1;});
in {
  "core:test-execution" =
    pkgs.runCommand "test-execution" {
      passthru.bloomery = [
        "NIXLIB-GRAPH-DERIVATIONS-052"
        "NIXLIB-GRAPH-DERIVATIONS-053"
        "NIXLIB-GRAPH-DERIVATIONS-054"
        "NIXLIB-GRAPH-DERIVATIONS-055"
        "NIXLIB-GRAPH-DERIVATIONS-056"
      ];
    } ''
      grep -Fx 'tests passed for runner' ${serial}/test-summary.txt
      grep -E 'Running integration test|stdout-first|stderr-first|second failure|Failed integration tests:' ${parallelLog} > actual
      cat > expected <<'LOG'
      Running integration test first...
      stdout-first
      stderr-first
      Running integration test second...
      second failure
      Running integration test third...
      Failed integration tests: first second
      LOG
      diff -u expected actual
      grep -F 'Unit test runner timed out after 1s' ${timeoutLog "src/lib.rs"}
      grep -F 'Integration test slow timed out after 1s' ${timeoutLog "tests/slow.rs"}
      touch "$out"
    '';

  "core:test-timings" = import ./test-timings.nix {
    inherit pkgs serial parallelLog timeoutLog;
  };
}
