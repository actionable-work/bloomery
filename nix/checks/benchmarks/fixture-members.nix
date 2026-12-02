# The fixture workspaces contain the member shapes the scenarios exercise.
{context}: let
  inherit (context) lib read exists simple standard;
  readMember = fixture: member: read (fixture + "/crates/${member}/Cargo.toml");
  declaresItoa = fixture: let
    manifest = read (fixture + "/Cargo.toml");
  in
    lib.hasInfix "[workspace.dependencies]" manifest && lib.hasInfix "itoa" manifest;
in
  context.contract {
    name = "fixture-members";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-FIXTURES-002"
      "REPOSITORY-BENCHMARKS-FIXTURES-003"
      "REPOSITORY-BENCHMARKS-FIXTURES-004"
      "REPOSITORY-BENCHMARKS-FIXTURES-005"
      "REPOSITORY-BENCHMARKS-FIXTURES-006"
    ];
    assertions = [
      {
        name = "the default binary depends on internal libraries";
        ok =
          lib.hasInfix "util" (readMember simple "app")
          && lib.hasInfix "shared" (readMember standard "app")
          && lib.hasInfix "leaf" (readMember standard "app");
      }
      {
        name = "an internal library is shared by several members";
        ok =
          lib.hasInfix "util" (readMember standard "shared")
          && lib.hasInfix "util" (readMember standard "leaf");
      }
      {
        name = "both fixtures declare a workspace registry dependency";
        ok = declaresItoa simple && declaresItoa standard;
      }
      {
        name = "a build script member exists";
        ok = exists (standard + "/crates/build/build.rs");
      }
      {
        name = "a proc-macro member exists and is consumed";
        ok =
          lib.hasInfix "proc-macro" (read (standard + "/crates/macros/src/lib.rs"))
          && lib.hasInfix "macros" (readMember standard "leaf");
      }
    ];
  }
