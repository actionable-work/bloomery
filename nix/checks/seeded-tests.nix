{
  pkgs,
  lib,
}: let
  builders = import ../../lib/builders/default.nix {inherit pkgs lib;};
  buildWithSoak = soak: src: test:
    ((builders.testCrateWith {}) {
      inherit src soak;
      pkg = {
        name = "runner";
        version = "0.1.0";
        crateName = "runner";
      };
      override = {inherit test;};
      edition = "2021";
    }).overrideAttrs {preCheck = "export NIX_BUILD_CORES=2";};
  failureLog = drv: "${pkgs.testers.testBuildFailure drv}/testBuildFailure.log";
  orderSrc = pkgs.runCommand "order-dependent" {} ''
    mkdir -p $out/src
    cat > $out/src/lib.rs <<'RS'
    use std::sync::atomic::{AtomicBool, Ordering};
    static READY: AtomicBool = AtomicBool::new(false);
    #[test]
    fn a() { READY.store(true, Ordering::SeqCst); }
    #[test]
    fn b() {
        assert!(READY.load(Ordering::SeqCst));
    }
    RS
  '';
  serialOrder = soak: (buildWithSoak soak orderSrc {}).overrideAttrs {RUST_TEST_THREADS = "1";};
  ordinary = serialOrder 0;
  soaked = serialOrder 1;
  tools = import ../../lib/builders/build-tools.nix {inherit pkgs;};
in {
  "core:seeded-tests" =
    assert !(ordinary ? BLOOMERY_SCHEDULE);
    assert builtins.hasAttr (builtins.unsafeDiscardStringContext tools.bloomery-test-runner.drvPath) (builtins.getContext ordinary.checkPhase);
    assert ordinary.drvPath == (ordinary.overrideAttrs {passthru = {};}).drvPath;
    assert (ordinary.hunt 1).drvPath != (ordinary.hunt 5).drvPath;
      pkgs.runCommand "seeded-tests" {
        nativeBuildInputs = [pkgs.rustc pkgs.stdenv.cc];
        passthru.bloomery = [
          "CLI-CHECK-FLAKE-008"
          "CLI-CHECK-FLAKE-009"
          "CLI-CHECK-FLAKE-012"
          "CLI-CHECK-FLAKE-013"
        ];
      } ''
        cp ${../../packages/rust/bins/test-runner/src/process.rs} ordinary.rs
        cp ${../../packages/rust/bins/test-runner/seeded/process.rs} seeded.rs
        rustc --edition=2024 --test seeded.rs -o runner-tests
        ./runner-tests
        grep -F 'tests passed' ${ordinary}/test-summary.txt
        grep -F 'tests passed' ${ordinary.hunt 5}/test-summary.txt
        grep -F 'Bloomery hunt seed 1 threads 1' ${failureLog (ordinary.hunt 1)}
        grep -F '"test":"b","status":"failed"' ${failureLog (ordinary.hunt 1)}
        grep -F 'Bloomery soak seed 1 threads 1' ${failureLog soaked}
        grep -F '"test":"b","status":"failed"' ${failureLog soaked}
        touch "$out"
      '';
}
