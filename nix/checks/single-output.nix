{
  pkgs,
  count,
  runner,
  seeded,
  nativeBuildInputs,
}:
pkgs.runCommand "single-program-output" {
  inherit nativeBuildInputs;
  passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-084"];
} ''
  mkdir tests
  cat > tests/a.rs <<'RS'
  #[test] fn logs() {
      assert!(std::process::Command::new("sh").arg("-c").arg("printf 'one\\ntwo' >&2").status().unwrap().success());
  }
  RS
  export RUSTC=${count}
  RUST_TEST_THREADS=1 ${runner} 30 serial --single-program tests/a.rs -- > plain || echo plain >> errors
  BLOOMERY_SCHEDULE=soak:2 ${seeded} 30 serial --single-program tests/a.rs -- > soak || echo soak >> errors
  cat plain soak
  if [[ -f errors ]]; then cat errors; exit 1; fi
  grep -F 'one' plain
  test "$(grep -c 'test result: ok' soak)" -eq 3
  if grep -q '^Own test program' plain soak; then exit 1; fi
  touch "$out"
''
