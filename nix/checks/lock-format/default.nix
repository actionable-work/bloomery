# Version-5 and version-6 bloomery.lock reader cases, one check per requirement.
{
  pkgs,
  lib,
}: let
  tests = import ../../../lib/workspace/lock-format.test.nix {inherit lib;};
  check = name: {passthru}: let
    failed = lib.runTests {${name} = tests.${name};};
  in
    pkgs.runCommand "bloomery-${name}" {inherit passthru;} (
      if failed == []
      then "touch $out"
      else "echo ${lib.escapeShellArg (builtins.toJSON failed)} >&2; exit 1"
    );
in
  (import ./contexts.nix {inherit check;})
  // (import ./edges.nix {inherit check;})
  // {
    "core:lock-shared-validation" = import ./shared.nix {inherit pkgs;};
    "core:lock-context-validation" = check "testLockContextValidation" {
      passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-038" "NIXLIB-GRAPH-RESOLUTION-039"];
    };
  }
