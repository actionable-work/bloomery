# The catalog defines a build scenario for every kind of workspace change.
{context}: let
  inherit (context) scenario;
  builds = id: builtins.elem "build" (scenario id).variants;
in
  context.contract {
    name = "scenario-catalog";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-SCENARIOS-001"
      "REPOSITORY-BENCHMARKS-SCENARIOS-002"
      "REPOSITORY-BENCHMARKS-SCENARIOS-003"
      "REPOSITORY-BENCHMARKS-SCENARIOS-004"
      "REPOSITORY-BENCHMARKS-SCENARIOS-005"
    ];
    assertions = [
      {
        name = "an unchanged build scenario exists";
        ok = builds "no-change" && (scenario "no-change").mutation == "none";
      }
      {
        name = "a single-member source build scenario exists";
        ok = builds "member-source";
      }
      {
        name = "a shared-member source build scenario exists";
        ok = builds "member-dependency-source";
      }
      {
        name = "a registry dependency build scenario exists";
        ok = builds "registry-dependency" && (scenario "registry-dependency").target == "Cargo.toml";
      }
      {
        name = "a new-member build scenario exists";
        ok = builds "member-add";
      }
    ];
  }
