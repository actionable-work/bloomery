# The catalog measures test-only edits and narrow transitive registry changes.
{context}: let
  inherit (context) scenario;
  measures = variant: id: builtins.elem variant (scenario id).variants;
  transitive = scenario "transitive-dependency";
in
  context.contract {
    name = "narrow-scenarios";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-SCENARIOS-018"
      "REPOSITORY-BENCHMARKS-SCENARIOS-019"
      "REPOSITORY-BENCHMARKS-SCENARIOS-020"
      "REPOSITORY-BENCHMARKS-SCENARIOS-021"
    ];
    assertions = [
      {
        name = "a lock-only transitive registry build scenario exists";
        ok =
          measures "build" "transitive-dependency"
          && transitive.mutation == "registry-lock"
          && transitive.target == "Cargo.lock";
      }
      {
        name = "a transitive registry check scenario exists";
        ok = measures "check" "transitive-dependency";
      }
      {
        name = "a test-only source build scenario exists";
        ok =
          measures "build" "test-source"
          && (scenario "test-source").target == "crates/util/tests/integration.rs";
      }
      {
        name = "a test-only source check scenario exists";
        ok = measures "check" "test-source";
      }
    ];
  }
