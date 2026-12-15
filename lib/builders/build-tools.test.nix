{pkgs}: let
  # Only the bootstrap builder is available. Evaluating the workspace would
  # require the rest of nixpkgs, including its module system.
  tools = import ./build-tools.nix {
    pkgs.buildPackages.runCommandCC = name: _: _: name;
  };
in
  assert tools.artifacts == "bloomery-artifacts";
    pkgs.runCommand "build-tools-laziness" {
      passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-066"];
    } "touch $out"
