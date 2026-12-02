# Each alternative builder compiles the shared fixture under the builder contract.
{context}: let
  inherit (context) has flakeFor exposesPackage exists lockFor;
  builds = name: input:
    has (flakeFor name) input
    && exposesPackage name
    && exists (lockFor name);
in
  context.contract {
    name = "alternatives";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-001"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-002"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-003"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-004"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-009"
    ];
    assertions = [
      {
        name = "a crane builder exists";
        ok = builds "crane" "ipetkov/crane";
      }
      {
        name = "a cargo2nix builder exists";
        ok = builds "cargo2nix" "cargo2nix/cargo2nix";
      }
      {
        name = "a crate2nix builder exists";
        ok = builds "crate2nix" "nix-community/crate2nix";
      }
      {
        name = "a naersk builder exists";
        ok = builds "naersk" "nix-community/naersk";
      }
      {
        name = "the rustPlatform baseline follows the builder contract";
        ok =
          builds "rustPlatform" "buildRustPackage"
          && has (flakeFor "rustPlatform") "checks.\${system}";
      }
    ];
  }
