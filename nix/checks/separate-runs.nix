{
  pkgs,
  lib,
  builders,
  fixture,
}: let
  build = tests: test: flags:
    (builders.testCrateWith {}) {
      inherit tests;
      src = fixture;
      pkg = {
        name = "runner";
        version = "0.1.0";
        crateName = "runner";
      };
      override = {
        inherit test;
        rustcFlags = flags;
      };
      edition = "2021";
    };
  on = {separateRuns = true;};
  enabled = build on {singleProgram = true;} [];
  changed = build on {singleProgram = true;} ["--cfg" "unused_marker"];
  off = build {} {} [];
  replay = enabled.replay {BLOOMERY_REPLAY = "integration:a";};
  seeds = map enabled.hunt [1 2 3];
  metadata = {passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-098" "NIXLIB-GRAPH-DERIVATIONS-099" "NIXLIB-GRAPH-DERIVATIONS-102"];};
in
  assert off.drvPath == (build on {separateRuns = false;} []).drvPath;
  assert off.drvPath == (build {separateRuns = false;} {} []).drvPath;
  assert !((builders.testCrateWith {}) {
    src = fixture;
    tests = on;
    override.env.__noChroot = "1";
    pkg = {
      name = "runner";
      version = "0.1.0";
      crateName = "runner";
    };
  } ? programs);
  assert off.drvPath == (enabled.overrideAttrs {}).drvPath;
    if !pkgs.stdenv.isLinux
    then assert !(enabled ? programs); pkgs.runCommand "ordinary" metadata "touch $out"
    else
      assert enabled.drvPath == (build {} (on // {singleProgram = true;}) []).drvPath;
      assert lib.all (run: run.programs.drvPath == enabled.programs.drvPath) (seeds ++ [replay]);
      assert lib.length (lib.unique (map (run: run.drvPath) seeds)) == 3;
      assert changed.programs.drvPath != enabled.programs.drvPath;
      assert (builtins.head enabled.bloomeryCutoff.inputs).drvPath == enabled.programs.drvPath;
        pkgs.runCommand "separate-runs" metadata ''
          for run in ${lib.escapeShellArgs (seeds ++ [enabled replay])}; do
            test -s "$run/test-summary.txt"
          done
          ${pkgs.jq}/bin/jq -e '.files | length == 3' ${enabled.testManifest}
          diff -qr ${enabled.programs} ${changed.programs}
          touch "$out"
        ''
