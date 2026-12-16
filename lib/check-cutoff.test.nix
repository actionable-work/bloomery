{
  lib,
  pkgs,
}: let
  catalog = import ./check-catalog.nix {inherit lib;};
  project = import ../packages/rust/libs/cli/check-catalog/src/nix/plan.nix;
  server = pkgs.writeText "server" "hello";
  wrapper = pkgs.writeShellScript "wrapper" "cat ${server}";
  checks.runtime = pkgs.runCommand "runtime" {passthru.bloomeryCutoff.inputs = [server];} "${wrapper} > $out";
  record = catalog.plan {
    inherit checks;
    system = pkgs.stdenv.hostPlatform.system;
  };
  read = value: builtins.fromJSON (builtins.unsafeDiscardStringContext value);
  expected = {
    success = true;
    drvPath = checks.runtime.drvPath;
    cutoff = [server.drvPath];
  };
in {
  "check-catalog:cutoff" =
    assert (read record.plan).plan.runtime == expected;
    assert (read (builtins.toJSON (project ["runtime"] checks))).plan.runtime == expected;
    assert lib.all (entry: entry == {path = true;}) (builtins.attrValues (builtins.getContext record.plan));
      pkgs.runCommand "bloomery-check-cutoff" {passthru.bloomery = ["CLI-CHECK-CUTOFF-001"];} "touch $out";
}
