# Every builder exposes a package and checks and takes the comparison mode.
{context}: let
  inherit (context) lib has flakeFor exposesPackage builders exists root measuredSystem bloomeryPackages bloomeryChecks;
  alternativeBuilders = builtins.filter (name: name != "bloomery") builders;
in
  context.contract {
    name = "builder-contract";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-FIXTURES-008"
      "REPOSITORY-BENCHMARKS-FIXTURES-009"
      "REPOSITORY-BENCHMARKS-FIXTURES-011"
      "REPOSITORY-BENCHMARKS-MODES-002"
    ];
    assertions = [
      {
        name = "every builder exposes a default package";
        ok =
          lib.all (name: exposesPackage name) alternativeBuilders
          && (!measuredSystem || bloomeryPackages ? default);
      }
      {
        name = "every builder exposes a check suite";
        ok =
          lib.all (name: has (flakeFor name) "checks.\${system}") alternativeBuilders
          && (!measuredSystem || bloomeryChecks != {});
      }
      {
        name = "the structural benchmark checks are registered";
        ok = has (root + "/nix/checks/default.nix") "./benchmarks";
      }
      {
        name = "every builder takes the mode input defaulting to idiomatic";
        ok =
          lib.all (name: has (flakeFor name) "mode.url = \"path:../../modes/idiomatic\"") builders
          && lib.all (name: has (flakeFor name) "mode.lib.mode") alternativeBuilders
          && exists (root + "/benchmarks/modes/idiomatic/flake.nix");
      }
    ];
  }
