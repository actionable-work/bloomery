{
  pkgs,
  lib,
  builders,
  fixture,
}: let
  root = ./combine;
  four = lib.fileset.toSource {
    inherit root;
    fileset = root;
  };
  three = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.difference root ./combine/tests/four;
  };
  threshold = {combineFrom = 4;};
  verify = threshold // {verify = true;};
  build = src: tests: singleProgram:
    (builders.testCrateWith {}) {
      inherit src tests;
      pkg = {
        name = "runner";
        version = "0.1.0";
        crateName = "runner";
      };
      override.test = {inherit singleProgram;};
      edition = "2021";
    };
  off = build root {} null;
  on = build root threshold null;
  checked = build root verify null;
  same = a: b: a.drvPath == b.drvPath;
  mkWorkspace = import ../../lib/mk-workspace.nix {inherit pkgs lib;};
  workspace = tests:
    (mkWorkspace {
      root = ../../tests/basic-workspace;
      source.members = ["bin-calc"];
      checks = {
        enable = true;
        inherit tests;
      };
      overrides.bin-calc.src = root;
      overrides.bin-calc.test.env = {
        preCheck = "exec 3>&1 > records";
        postCheck = "exec >&3; cat records";
        postInstall = "cp records $out/";
      };
    }).checks;
  separate = workspace {combineFrom = 5;};
  combined = workspace threshold;
  split = workspace (verify // {separateRuns = true;});
in
  pkgs.runCommand "single-threshold" {
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-093" "NIXLIB-GRAPH-DERIVATIONS-094" "NIXLIB-GRAPH-DERIVATIONS-095" "NIXLIB-GRAPH-DERIVATIONS-097" "NIXLIB-GRAPH-DERIVATIONS-099"];
  } ''
    test "${lib.boolToString (same (build three {} null) (build three threshold null))}" = true
    test "${lib.boolToString (same (build three verify null) (build three {} null))}" = true
    test "${lib.boolToString (lib.hasInfix " --single-program " (build four threshold null).checkPhase)}" = true
    test "${lib.boolToString (lib.hasInfix " --single-program " (build three {combineFrom = 3;} null).checkPhase)}" = true
    test "${lib.boolToString (same (build three {} false) (build three threshold null))}" = true
    test "${lib.boolToString (same (build fixture threshold null) (build fixture {} null))}" = true
    test "${lib.boolToString (same (build fixture {} false) (build fixture {} null))}" = true
    test "${lib.boolToString (same off (build root {verify = true;} null))}" = true
    test "${lib.boolToString (same off (build root {} false))}" = true
    test "${lib.boolToString (same off (build root verify false))}" = true
    test "${lib.boolToString (same off (build root threshold 5))}" = true
    test "${lib.boolToString (same on (build root verify 4))}" = true
    test "${lib.boolToString (same on (build root verify true))}" = true
    test "${lib.boolToString (same off (checked.overrideAttrs {}))}" = true
    test "${lib.boolToString (same checked (build root {} "verify"))}" = true
    test "${lib.boolToString (lib.hasInfix " --verify-single-program " checked.checkPhase)}" = true
    test "${lib.boolToString (builtins.attrNames separate == builtins.attrNames combined)}" = true
    test "${lib.boolToString (!(lib.hasInfix "--single-program" separate."bin-calc:test".checkPhase))}" = true
    test "${lib.boolToString (lib.hasInfix " --single-program " combined."bin-calc:test".checkPhase)}" = true
    keys() {
      sed -n 's/^@bloomery-test\(-binary\)\? //p' "$1/records" |
        ${pkgs.jq}/bin/jq -r '"bin-calc:test \(.kind) \(.binary|tojson) " + (if .test then "test " + .test else "binary" end)' | sort
    }
    keys ${separate."bin-calc:test"} > before
    keys ${combined."bin-calc:test"} > after
    test "$(wc -l < before)" -eq 8
    diff -u before after
    keys ${split."bin-calc:test"} > split
    diff -u before split
    touch "$out"
  ''
