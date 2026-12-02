# Scenarios declare what they change, and lock regeneration stays within it.
{context}: let
  inherit (context) lib catalog;
  declares = key: lib.all (scenario: scenario ? ${key}) catalog.scenarios;
in
  context.contract {
    name = "scenario-contract";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-SCENARIOS-010"
      "REPOSITORY-BENCHMARKS-SCENARIOS-012"
      "REPOSITORY-BENCHMARKS-SCENARIOS-017"
      "REPOSITORY-BENCHMARKS-HARNESS-030"
    ];
    assertions = [
      {
        name = "scenarios declare their mutation and affected members";
        ok = lib.all declares ["id" "target" "mutation" "affected" "variants"];
      }
      {
        name = "scenario targets stay inside the workspace";
        ok =
          lib.all (
            scenario:
              scenario.target
              == null
              || lib.hasPrefix "crates/" scenario.target
              || scenario.target == "Cargo.toml"
              || scenario.target == "Cargo.lock"
          )
          catalog.scenarios;
      }
      {
        name = "scenarios declare their lock changes";
        ok =
          declares "lock_changes"
          && lib.all (scenario: scenario.lock_changes ? packages && scenario.lock_changes ? members) catalog.scenarios;
      }
    ];
    # Lock regeneration re-resolves only the mutated requirement.
    tests = ["RegenerateTest" "LockChangesTest"];
  }
