{
  pkgs,
  builders,
}: let
  fixture = pkgs.runCommand "parallel-source" {} ''
    mkdir -p "$out"/{src,tests}
    echo '#[test] fn unit() { assert_eq!(env!("CARGO_MANIFEST_DIR"), std::env::current_dir().unwrap().to_str().unwrap()); }' > "$out/src/lib.rs"
    echo '#[test] fn send() { std::fs::write("pipe", b"ok").unwrap(); }' > "$out/tests/send.rs"
    echo '#[test] fn receive() { assert_eq!(std::fs::read("pipe").unwrap(), b"ok"); }' > "$out/tests/receive.rs"
  '';
  check = (builders.testCrateWith {}) {
    src = fixture;
    pkg = {
      name = "parallel";
      version = "0.1.0";
      crateName = "parallel";
    };
    override = {
      test = {
        separateRuns = true;
        timeoutSeconds = 10;
      };
      env.preCheck = ''
        export NIX_BUILD_CORES=2
        mkfifo pipe
        if command -v rustc; then exit 1; fi
      '';
    };
    edition = "2021";
  };
  fake = pkgs.writeShellScript "unit-results" ''
    for test in $reported; do
      echo "test $test ... ok <0.000s>"
    done
    echo "test result: ok. $total passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; done"
  '';
  metadata = {passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-100" "NIXLIB-GRAPH-DERIVATIONS-101"];};
in
  if !pkgs.stdenv.isLinux
  then pkgs.runCommand "ordinary" metadata "touch $out"
  else
    pkgs.runCommand "separate-results" metadata ''
      test -s ${check}/test-summary.txt
      mkdir src
      cd src
      ln -s ${check.programs}/bin/* .
      export CRATE_NAME=parallel BLOOMERY_TEST_MANIFEST=$PWD/inventory
      cp ${check.testManifest} inventory
      run() {
        ${check.testRunner}/bin/bloomery-test-runner 10 parallel "$@" --
      }
      for files in "tests/receive.rs" "tests/receive.rs tests/send.rs tests/send.rs" "tests/receive.rs tests/send.rs tests/unknown.rs"; do
        if run $files >log 2>&1; then exit 1; fi
        grep -E 'duplicate integration target|files differ' log
      done
      export BLOOMERY_REPLAY=unit:parallel
      run tests/receive.rs tests/send.rs
      # Enumerate all reports of length zero through two over a known and
      # an unknown name. Vary totals independently of readable names.
      ln -sf ${fake} _unit_test_runner
      for total in 0 1 2; do
        export total
        for first in "" unit unknown; do
          for second in "" unit unknown; do
            export reported="$first $second"
            if run tests/receive.rs tests/send.rs >log 2>&1; then
              actual=ok
            else
              grep 'test inventory mismatch' log
              actual=bad
            fi
            expected=bad
            if [[ $total == 1 && ( "$reported" == ' ' || "$reported" == ' unit' || "$reported" == 'unit ' ) ]]; then expected=ok; fi
            test "$actual" = "$expected"
          done
        done
      done
      touch "$out"
    ''
