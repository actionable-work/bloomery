# One command runs the suite through the benchmarks and root flakes.
{context}: let
  inherit (context) has exists root benchmarks;
  benchmarksFlake = benchmarks + "/flake.nix";
in
  context.contract {
    name = "entry-points";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-HARNESS-002"
      "REPOSITORY-BENCHMARKS-HARNESS-010"
      "REPOSITORY-BENCHMARKS-HARNESS-012"
      "REPOSITORY-BENCHMARKS-HARNESS-020"
      "REPOSITORY-BENCHMARKS-HARNESS-025"
    ];
    assertions = [
      {
        name = "one entry point runs every builder and scenario";
        ok = exists (benchmarks + "/run.sh");
      }
      {
        name = "the benchmarks flake exposes a bench app";
        ok = has benchmarksFlake "apps" && has benchmarksFlake "bench";
      }
      {
        name = "the benchmarks directory is a flake";
        ok = has benchmarksFlake "outputs";
      }
      {
        name = "the root flake exposes a bench app";
        ok = has (root + "/flake.nix") "bloomery-bench";
      }
    ];
    # Every cell exports hyperfine JSON, and one run covers the whole matrix.
    tests = ["RunMatrixTest" "CmdRunTest"];
  }
