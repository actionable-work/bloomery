{
  pkgs,
  tools,
  lib,
  workspace,
  root,
  checks,
  expectLog,
}: let
  otherTools = import ../../../lib/builders/build-tools.nix {
    inherit pkgs;
    analysisSource = pkgs.writeText "alternate.rs" "fn main() {}";
  };
  other = import ../../../lib/mk-workspace.nix {
    inherit pkgs lib;
    tools = otherTools;
  } {inherit root checks;};
  paths = ws: lib.mapAttrs (_: drv: drv.drvPath) (ws.packages // ws.checks);
  original = paths workspace;
  changed = paths other;
  broken = workspace.checks."app:unused-dependencies".overrideAttrs (old: {
    buildPhase =
      builtins.replaceStrings ["set -eu" "${tools.bloomery-unused-analyzer}/bin/bloomery-unused-analyzer"] [
        ''
          set -eu
          echo "worker $0"
          if [[ "$0" == 1 ]]; then exit 1; fi
        ''
        "echo analyzer invoked && ${tools.bloomery-unused-analyzer}/bin/bloomery-unused-analyzer"
      ]
      old.buildPhase;
  });
in {
  "core:unused-dependencies-isolation" =
    assert original ? "app:test";
    assert original ? "app:unused-dependencies";
    assert lib.all (key: (original.${key} != changed.${key}) == lib.hasSuffix ":unused-dependencies" key) (builtins.attrNames original);
      pkgs.runCommand "analysis-isolation" {
        passthru.bloomery = ["NIXLIB-GRAPH-UNUSED-026"];
      } "touch $out";
  "core:unused-dependencies-pool" =
    pkgs.runCommandCC "analysis-pool-tests" {
      nativeBuildInputs = [pkgs.rustc];
      passthru.bloomery = [
        "NIXLIB-GRAPH-UNUSED-022"
        "NIXLIB-GRAPH-UNUSED-023"
        "NIXLIB-GRAPH-UNUSED-024"
        "NIXLIB-GRAPH-UNUSED-025"
      ];
    } ''
      cp ${../../../lib/builders/analysis_pool.rs} pool.rs
      cp ${../../../lib/builders/analysis_pool_tests.rs} analysis_pool_tests.rs
      rustc --edition=2024 --test pool.rs -o tests
      ./tests
      touch "$out"
    '';
  "core:unused-dependencies-join" = expectLog {
    name = "analysis-join";
    passthru.bloomery = ["NIXLIB-GRAPH-UNUSED-022"];
    failure = pkgs.testers.testBuildFailure broken;
    script = ''
      count=$(grep -c '^Analyzing ' "$log")
      test "$count" -gt 1
      grep '^worker ' "$log" | cut -d' ' -f2 > actual
      seq "$count" > expected
      diff expected actual
      absent "analyzer invoked"
    '';
  };
}
