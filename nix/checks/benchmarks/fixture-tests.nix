# The fixtures carry the targets the narrow scenarios edit.
{context}: let
  inherit (context) lib read exists simple standard;
  integrationTest = fixture: exists (fixture + "/crates/util/tests/integration.rs");
  lock = builtins.fromTOML (read (standard + "/Cargo.lock"));
  dependents = name:
    map (package: package.name)
    (builtins.filter (package: builtins.elem name (map (dep: builtins.head (lib.splitString " " dep)) (package.dependencies or []))) lock.package);
in
  context.contract {
    name = "fixture-tests";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-FIXTURES-015"
      "REPOSITORY-BENCHMARKS-FIXTURES-016"
    ];
    assertions = [
      {
        name = "both fixtures carry a util integration test";
        ok = integrationTest simple && integrationTest standard;
      }
      {
        name = "clap_lex is locked and reached only through clap";
        ok = dependents "clap_lex" == ["clap_builder"] && dependents "clap_builder" == ["clap"];
      }
    ];
  }
