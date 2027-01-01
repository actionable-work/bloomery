{
  pkgs,
  lib,
}: let
  tools = import ../../lib/builders/build-tools.nix {inherit pkgs;};
  builders = import ../../lib/builders/default.nix {inherit pkgs lib;};
  fixture = pkgs.runCommand "single-program-source" {} ''
    mkdir -p $out/tests/{common,values,empty}
    echo 'pub fn value() -> u32 { use std::sync::atomic::{AtomicBool, Ordering}; static USED: AtomicBool = AtomicBool::new(false); assert!(!USED.swap(true, Ordering::SeqCst)); assert_eq!(super::values::VALUE, crate::values::VALUE); crate::values::VALUE }' > $out/tests/common/mod.rs
    echo 'pub const VALUE: u32 = 42;' > $out/tests/values/mod.rs
    for name in a ba; do
      cat > $out/tests/$name.rs <<'RS'
    // crate::unknown and macro_rules! in comments are harmless.
    const _: &str = "crate::unknown #[macro_export]";
    mod /* shared */ common;
    mod values;
    #[test] fn same() { assert_eq!(common::value(), 42); }
    #[test] #[ignore] fn skip() { panic!() }
    RS
    done
    echo '//! An empty target with a shared helper.' > $out/tests/empty/main.rs
    echo '#[path = "../common/mod.rs"] mod common; #[path = "../values/mod.rs"] mod values;' >> $out/tests/empty/main.rs
  '';
  build = test:
    (builders.testCrateWith {}) {
      src = fixture;
      pkg = {
        name = "runner";
        version = "0.1.0";
        crateName = "runner";
      };
      override = {inherit test;};
      edition = "2021";
    };
  enabled = build {singleProgram = true;};
  ordinary = build {};
  runner = "${tools.bloomery-test-runner}/bin/bloomery-test-runner";
  seeded = "${tools.seededRunner}/bin/bloomery-test-runner";
  nativeBuildInputs = [pkgs.rustc pkgs.stdenv.cc];
  count = pkgs.writeShellScript "count-compiler" ''
    echo call >> calls
    if [[ $2 == _bloomery_shared.rs ]] && [[ -f tests/common/mod.rs ]]; then
      test "$(grep -c "mod common;" "$2")" -eq 1 || exit 1
      test "$(grep -c "mod values;" "$2")" -eq 1 || exit 1
    fi
    exec ${pkgs.rustc}/bin/rustc "$@"
  '';
in {
  "core:single-program" =
    assert ordinary.drvPath == (build {singleProgram = false;}).drvPath;
    assert ordinary.drvPath != enabled.drvPath;
      pkgs.runCommand "single-program" {
        inherit nativeBuildInputs;
        passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-070" "NIXLIB-GRAPH-DERIVATIONS-071" "NIXLIB-GRAPH-DERIVATIONS-072"];
      } ''
        cp -r ${fixture}/tests .
        chmod -R u+w tests
        export RUSTC=${count}
        ${runner} 30 parallel --single-program tests/*.rs tests/empty/main.rs -- --edition=2021 > log
        cat log
        echo "compiler calls $(wc -l < calls)"
        test "$(wc -l < calls)" -eq 1
        test "$(grep -c '0 filtered out' log)" -eq 3
        grep -Fx "running 0 tests" log
        test "$(grep -c '^@bloomery-test ' log)" -eq 4
        for name in a ba; do
          grep -F "\"binary\":\"$name\",\"test\":\"same\",\"status\":\"ok\"" log
          grep -F "\"binary\":\"$name\",\"test\":\"skip\",\"status\":\"ignored\"" log
        done
        echo '#![allow(dead_code)]' > tests/own.rs
        echo '#[test] fn own() { assert_eq!(module_path!(), "own"); }' >> tests/own.rs
        : > calls
        ${runner} 30 serial --single-program tests/*.rs -- --edition=2021 > mixed
        test "$(wc -l < calls)" -eq 2
        grep -Fx "Own test program for tests/own.rs: uses module_path!" mixed
        grep -F '"binary":"own","test":"own","status":"ok"' mixed
        grep -F 'tests passed' ${enabled}/test-summary.txt
        touch "$out"
      '';

  "core:single-program-seeds" =
    pkgs.runCommand "single-program-seeds" {
      inherit nativeBuildInputs;
      passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-075"];
    } ''
      cp -r ${fixture}/tests .
      chmod -R u+w tests
      export RUSTC=${count}
      for schedule in soak:1 hunt:2; do
        BLOOMERY_SCHEDULE=$schedule ${seeded} 30 serial --single-program tests/*.rs tests/empty/main.rs -- --edition=2021 > log
        repeats=1
        if [[ $schedule == soak:* ]]; then repeats=2; fi
        test "$(grep -c 'running 0 tests' log)" -eq "$repeats"
        test "$(grep -c '^@bloomery-test ' log)" -eq "$((4 * repeats))"
        test "$(grep -c '^Bloomery .* seed' log)" -eq 3
        test "$(grep -c '"plain_runner":false' log)" -eq 3
      done
      test "$(wc -l < calls)" -eq 2
      BLOOMERY_REPLAY=integration:a ${runner} 30 serial --single-program tests/*.rs -- --edition=2021 > replay
      test "$(grep -c '^@bloomery-test ' replay)" -eq 2
      grep -F 'Running integration test a...' replay
      grep -F 'tests passed' ${enabled.hunt 2}/test-summary.txt
      touch "$out"
    '';

  "core:single-program-output" = import ./single-output.nix {inherit pkgs count runner seeded nativeBuildInputs;};

  "core:single-program-failures" = import ./single-failures.nix {inherit pkgs count runner nativeBuildInputs;};

  "core:single-program-retry" =
    pkgs.runCommand "single-program-retry" {
      inherit nativeBuildInputs;
      passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-074"];
    } ''
      cp -r ${fixture}/tests .
      chmod -R u+w tests
      echo '#[test] fn broken() { missing(); }' >> tests/ba.rs
      if RUSTC=${count} ${runner} 30 serial --single-program tests/*.rs -- --edition=2021 > log; then exit 1; fi
      test "$(wc -l < calls)" -eq 3
      grep -F 'Own test program for tests/ba.rs: combined compilation failed' log
      grep -F 'tests/ba.rs:' log
      grep -Fx 'Integration test ba failed to compile' log
      test "$(grep -c 'failed to compile' log)" -eq 1
      touch "$out"
    '';

  "core:single-program-verify" = import ./single-verify.nix {inherit pkgs lib build;};
  "core:single-program-listing" = import ./single-listing.nix {inherit pkgs runner seeded;};
  "core:single-program-selection" = import ./single-selection.nix {inherit pkgs runner count nativeBuildInputs;};
  "core:single-program-fallbacks" = import ./single-fallbacks.nix {inherit pkgs runner;};
}
