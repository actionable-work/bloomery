{
  pkgs,
  runner,
  count,
  nativeBuildInputs,
}:
pkgs.runCommand "single-selection" {
  inherit nativeBuildInputs;
  passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-072" "NIXLIB-GRAPH-DERIVATIONS-086" "NIXLIB-GRAPH-DERIVATIONS-089"];
} ''
  # Exhaust the small product of target names, nested modules and statuses.
  # Derive the expected records from the source layout, independently of
  # libtest's listing, filter matching and output normalization.
  mkdir tests
  for target in a ba aba; do
    for nested in a ba aba; do
      echo "mod $nested {" >> "tests/$target.rs"
      for status in ok ignored; do
        if [[ $status == ignored ]]; then echo '#[ignore]' >> "tests/$target.rs"; fi
        echo "#[test] fn $status() {}" >> "tests/$target.rs"
        echo "$target $nested::$status $status" >> expected
      done
      echo '}' >> "tests/$target.rs"
    done
  done
  RUSTC=${count} ${runner} 30 parallel --single-program tests/*.rs -- --edition=2021 > log
  test "$(wc -l < calls)" -eq 1
  sed -n 's/^@bloomery-test //p' log | ${pkgs.jq}/bin/jq -r '[.binary,.test,.status] | join(" ")' > actual
  diff -u <(sort expected) <(sort actual)
  echo '#[macro_export] macro_rules! source { () => { file!() } }' > dep.rs
  rustc --crate-type=lib dep.rs
  mkdir tests/support
  echo 'pub fn f() {} mod inner { pub fn g() { super::f(); } }' > tests/support/mod.rs
  echo 'pub mod support; #[test] fn location() { assert_eq!(dep::source!(), "tests/path.rs"); }' > tests/path.rs
  : > calls
  RUSTC=${count} ${runner} 30 serial --single-program tests/path.rs -- --edition=2021 --extern dep=libdep.rlib > log || { cat log; exit 1; }
  cat log
  test "$(wc -l < calls)" -eq 1
  if grep -q '^Own test program' log; then exit 1; fi
  touch "$out"
''
