# Failed builds, generators, seeds, and derivation drift fail loudly.
{context}: let
  inherit (context) lib catalog builders modeIds derivations;
  hasExpectation = mode: fixture: builder: scenario: variant:
    (((derivations.${mode} or {}).${fixture} or {}).${builder} or {}).${scenario} or {} ? ${variant};
  # Scenarios without `fixtures` measure every fixture group.
  measured = fixture: builtins.filter (scenario: builtins.elem fixture.id (scenario.fixtures or [fixture.id])) catalog.scenarios;
in
  context.contract {
    name = "failures";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-HARNESS-009"
      "REPOSITORY-BENCHMARKS-HARNESS-027"
      "REPOSITORY-BENCHMARKS-HARNESS-029"
      "REPOSITORY-BENCHMARKS-HARNESS-033"
      "REPOSITORY-BENCHMARKS-HARNESS-034"
    ];
    assertions = [
      {
        name = "derivation expectations cover every mode, fixture, builder, and scenario";
        ok = lib.all (mode:
          lib.all (fixture:
            lib.all (builder:
              lib.all (scenario:
                lib.all (hasExpectation mode fixture.id builder scenario.id) scenario.variants)
              (measured fixture))
            builders)
          catalog.fixtures)
        modeIds;
      }
    ];
    tests = ["RunMatrixTest" "CmdRunTest" "RunBuilderTest" "RegenerateTest" "SeedTest"];
  }
