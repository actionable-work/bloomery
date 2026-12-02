# Check variants time each builder's own check suite.
{context}: let
  inherit (context) scenario has flakeFor measuredSystem bloomeryChecks;
  checks = id: builtins.elem "check" (scenario id).variants;
in
  context.contract {
    name = "check-scenarios";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-SCENARIOS-006"
      "REPOSITORY-BENCHMARKS-SCENARIOS-007"
      "REPOSITORY-BENCHMARKS-SCENARIOS-008"
      "REPOSITORY-BENCHMARKS-SCENARIOS-009"
      "REPOSITORY-BENCHMARKS-SCENARIOS-014"
    ];
    assertions = [
      {
        name = "an unchanged check scenario exists";
        ok = checks "no-change";
      }
      {
        name = "a single-member source check scenario exists";
        ok = checks "member-source";
      }
      {
        name = "a shared-member source check scenario exists";
        ok = checks "member-dependency-source";
      }
      {
        name = "a registry dependency check scenario exists";
        ok = checks "registry-dependency";
      }
      {
        name = "Bloomery checks run per crate and alternatives keep their own granularity";
        ok =
          has (flakeFor "crane") "cargoClippy"
          && (!measuredSystem || (bloomeryChecks ? "app:test" && bloomeryChecks ? "util:clippy"));
      }
    ];
  }
