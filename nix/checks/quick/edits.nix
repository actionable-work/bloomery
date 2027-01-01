{
  pkgs,
  lib,
  tool,
  matrix,
  components,
}:
pkgs.runCommand "quick-benchmark" {
  passthru.bloomery =
    [
      "REPOSITORY-BENCHMARKS-QUICK-010"
      "REPOSITORY-BENCHMARKS-QUICK-011"
      "REPOSITORY-BENCHMARKS-QUICK-019"
      "REPOSITORY-BENCHMARKS-QUICK-020"
      "REPOSITORY-BENCHMARKS-FIXTURES-018"
    ]
    ++ lib.concatMap (check: check.bloomery) ([tool matrix] ++ components);
} ''
  test -x ${tool}
  for result in ${lib.concatStringsSep " " (map toString components)}; do test -e "$result"; done
  cp ${matrix} "$out"
''
