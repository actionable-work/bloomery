# Builders declare their coverage and settings; the harness checks and records them.
{context}: let
  inherit (context) lib has flakeFor builders measuredSystem bloomeryChecks bloomeryDeclaration;
  coverageKinds = ["test" "clippy" "doc" "doctest"];
in
  context.contract {
    name = "declarations";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-FIXTURES-014"
      "REPOSITORY-BENCHMARKS-HARNESS-041"
      "REPOSITORY-BENCHMARKS-HARNESS-042"
    ];
    assertions = [
      {
        name = "every builder subflake exposes lib.benchmark";
        ok = lib.all (name: has (flakeFor name) "benchmark = ") builders;
      }
      {
        name = "the Bloomery declaration names only checks the subflake exposes";
        ok =
          !measuredSystem
          || lib.all (kind: lib.all (check: bloomeryChecks ? ${check}) bloomeryDeclaration.coverage.${kind}) coverageKinds;
      }
    ];
    # Declarations naming missing checks fail the builder; runs record the rest.
    tests = ["DeclarationTest" "RunMatrixTest" "CmdRunTest"];
  }
