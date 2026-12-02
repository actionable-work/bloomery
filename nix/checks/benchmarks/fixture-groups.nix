# The two fixture groups share scenario targets, tests, and one release profile.
{context}: let
  inherit (context) lib read has exists root simple standard catalog flakeFor builders;
  manifests = map (fixture: read (fixture + "/Cargo.toml")) [simple standard];
in
  context.contract {
    name = "fixture-groups";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-FIXTURES-001"
      "REPOSITORY-BENCHMARKS-FIXTURES-007"
      "REPOSITORY-BENCHMARKS-FIXTURES-010"
      "REPOSITORY-BENCHMARKS-FIXTURES-012"
      "REPOSITORY-BENCHMARKS-FIXTURES-013"
    ];
    assertions = [
      {
        name = "every builder consumes the fixture through a workspace path input";
        ok =
          lib.all (name: has (flakeFor name) "workspace.url = \"path:../../fixtures/standard\"") builders;
      }
      {
        name = "fixtures contain unit tests and a doctest";
        ok =
          has (simple + "/crates/util/src/lib.rs") "cfg(test)"
          && has (standard + "/crates/util/src/lib.rs") "cfg(test)"
          && has (standard + "/crates/leaf/src/lib.rs") "/// ```";
      }
      {
        name = "the root flake does not compose benchmark subflakes";
        ok = !(has (root + "/flake.nix") "benchmarks/flakes");
      }
      {
        name = "the catalog lists a simple and a standard group with shared targets";
        ok =
          map (fixture: fixture.id) catalog.fixtures
          == ["simple" "standard"]
          && has (standard + "/Cargo.toml") "axum"
          && has (standard + "/Cargo.toml") "clap"
          && lib.all (
            fixture:
              lib.all (
                scenario: scenario.target == null || exists (root + "/${fixture.path}/${scenario.target}")
              )
              catalog.scenarios
          )
          catalog.fixtures;
      }
      {
        name = "fixture profiles set only opt-level";
        ok =
          lib.all (
            manifest:
              lib.hasInfix "[profile.release]\nopt-level = 3\n" manifest
              && !(lib.hasInfix "lto" manifest)
              && !(lib.hasInfix "codegen-units" manifest)
          )
          manifests;
      }
    ];
    # Every command overrides the workspace input with the fixture group.
    tests = ["NixInputsTest"];
  }
