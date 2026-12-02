# The harness measures both comparison modes and applies each mode's settings.
{context}: let
  inherit (context) lib read has exists flakeFor modes modeIds simple standard;
in
  context.contract {
    name = "modes";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-MODES-001"
      "REPOSITORY-BENCHMARKS-MODES-003"
      "REPOSITORY-BENCHMARKS-MODES-005"
    ];
    assertions = [
      {
        name = "the catalog lists the idiomatic and equivalent modes";
        ok =
          modeIds
          == ["idiomatic" "equivalent"]
          && lib.all (id: has (modes + "/${id}/flake.nix") "lib.mode = \"${id}\"") modeIds
          && lib.all (id: exists (modes + "/${id}/bloomery-config.toml")) modeIds;
      }
      {
        name = "fixture Bloomery configs equal the idiomatic mode config";
        ok =
          lib.all (fixture: read (fixture + "/.bloomery/config.toml") == read (modes + "/idiomatic/bloomery-config.toml"))
          [simple standard];
      }
      {
        name = "idiomatic builders follow their documented patterns";
        ok =
          has (modes + "/idiomatic/bloomery-config.toml") "[checks.crates]\nenable = true"
          && has (flakeFor "crane") "cargoNextest"
          && has (flakeFor "crane") "--all-targets -- --deny warnings"
          && has (flakeFor "naersk") "mode = \"clippy\""
          && has (flakeFor "rustPlatform") "doCheck = !equivalent"
          && has (flakeFor "cargo2nix") "rustBuilder.runTests";
      }
    ];
    # Every command carries the mode override, and every mode is seeded and timed.
    tests = ["NixInputsTest" "RunMatrixTest"];
  }
