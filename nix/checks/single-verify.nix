{
  pkgs,
  lib,
  build,
}: let
  verified = build {singleProgram = "verify";};
in
  assert lib.hasInfix " --verify-single-program " verified.checkPhase;
    pkgs.runCommand "single-verify" {
      passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-085" "NIXLIB-GRAPH-DERIVATIONS-088"];
    } ''
      test "${lib.boolToString (builtins.tryEval (build {singleProgram = 0;}).checkPhase).success}" = false
      grep -F 'tests passed' ${verified}/test-summary.txt
      touch "$out"
    ''
