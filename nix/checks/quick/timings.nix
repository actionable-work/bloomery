{
  pkgs,
  root,
}:
pkgs.runCommandCC "quick-bench" {
  nativeBuildInputs = [pkgs.rustc];
  passthru.bloomery = ["REPOSITORY-BENCHMARKS-QUICK-004" "REPOSITORY-BENCHMARKS-QUICK-005"];
} ''
  rustc --edition 2021 --test ${root + "/benchmarks/quick/main.rs"} -o tests
  ./tests
  rustc --edition 2021 ${root + "/benchmarks/quick/main.rs"} -o "$out"
''
