{
  pkgs,
  lib,
  enabled,
  nativeBuildInputs,
  fixture,
  count,
  seeded,
  runner,
}:
assert lib.hasInfix " --single-program " (enabled.hunt 2).checkPhase;
assert lib.hasInfix " --single-program " (enabled.replay {BLOOMERY_REPLAY = "integration:a";}).checkPhase;
  pkgs.runCommand "single-program-seeds" {
    inherit nativeBuildInputs;
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-075" "NIXLIB-GRAPH-DERIVATIONS-092"];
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
    grep -F 'mod ba;' replay-source || { cat replay-source; exit 1; }
    test "$(grep -c '^@bloomery-test ' replay)" -eq 2
    grep -F 'Running integration test a...' replay
    grep -F 'tests passed' ${enabled.hunt 2}/test-summary.txt
    touch "$out"
  ''
