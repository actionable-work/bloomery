{
  pkgs,
  builders,
}: let
  generated = pkgs.runCommand "generated-tests" {} ''
    mkdir -p "$out/tests"
    echo '#![allow(dead_code)]' > "$out/tests/own.rs"
    echo '#[test] fn present() {}' > "$out/tests/shared.rs"
  '';
  run = tests: singleProgram:
    (builders.testCrateWith {}) {
      src = generated;
      inherit tests;
      pkg = {
        name = "runner";
        version = "0.1.0";
        crateName = "runner";
      };
      override.test = {inherit singleProgram;};
      override.env = {
        preCheck = "exec 3>&1 > records";
        postCheck = "exec >&3; cat records";
        postInstall = "cp records $out/";
      };
      edition = "2021";
    };
in
  pkgs.runCommand "single-count" {
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-103" "NIXLIB-GRAPH-DERIVATIONS-104"];
  } ''
    grep -Fx 'Verification summary: skipped own' ${run {separateRuns = true;} "verify"}/records || echo summary >> errors
    message='Could not count integration files during evaluation; using separate programs'
    grep -Fx "$message" ${run {combineFrom = 2;} null}/records || echo count >> errors
    grep -Fx "$message" ${run {separateRuns = true;} 2}/records || echo split >> errors
    if [ -f errors ]; then cat errors; exit 1; fi
    touch "$out"
  ''
