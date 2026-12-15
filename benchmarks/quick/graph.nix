{
  source,
  fixture,
  nixpkgs,
  treefmt,
  system,
}: let
  pkgs = import nixpkgs {inherit system;};
  bloomeryLib = {
    pkgs,
    lib ? pkgs.lib,
  }:
    import (source + "/lib") {
      inherit pkgs lib;
      treefmtNix.lib = import treefmt;
    };
  mkFlake = import (source + "/lib/mk-flake.nix") {inherit bloomeryLib;};
  flake = mkFlake {
    nixpkgs = {
      inherit (pkgs) lib;
      legacyPackages.${system} = pkgs;
    };
    systems = [system];
    root = fixture;
  };
  paths = set: map (drv: drv.drvPath) (builtins.attrValues set);
in {
  app = flake.packages.${system}.app;
  graphs = {
    packages = paths flake.packages.${system};
    checks = paths flake.checks.${system};
  };
}
