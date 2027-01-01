{
  pkgs,
  count,
  runner,
  nativeBuildInputs,
}:
pkgs.runCommand "single-program-failures" {
  inherit nativeBuildInputs;
  passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-076"];
} ''
  mkdir tests
  echo '#[test] fn abort() { std::process::abort() }' > tests/crash.rs
  echo '#[test] fn fail() { panic!("fail::fail stays in the message") }' > tests/fail.rs
  echo '#[test] fn hang() { loop { std::thread::park(); } }' > tests/hang.rs
  echo '#[test] fn last() {}' > tests/last.rs
  if RUSTC=${count} NIX_BUILD_CORES=4 ${runner} 2 parallel --single-program tests/*.rs -- --edition=2021 > log; then exit 1; fi
  cat log
  test "$(wc -l < calls)" -eq 1
  grep -F '"binary":"crash","plain_runner":true,"status":"failed"' log
  grep -F '"binary":"fail","test":"fail","status":"failed"' log
  grep -F 'fail::fail stays in the message' log
  grep -Fx 'Integration test hang timed out after 2s' log
  grep -F '"binary":"last","test":"last","status":"ok"' log
  grep -Fx 'Failed integration tests: crash fail hang' log
  touch "$out"
''
