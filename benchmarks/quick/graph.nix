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
  identities = let
    pathsByName = builtins.mapAttrs (_: drv: drv.drvPath);
    scripts =
      pkgs.lib.mapAttrs' (name: drv: pkgs.lib.nameValuePair (pkgs.lib.removeSuffix ":lib" name) drv.buildScript)
      (pkgs.lib.filterAttrs (name: drv: pkgs.lib.hasSuffix ":lib" name && drv.buildScript or null != null) flake.checks.${system});
  in {
    packages = pathsByName flake.packages.${system};
    checks = pathsByName flake.checks.${system};
    scripts = pathsByName scripts;
    compilers = builtins.mapAttrs (_: script: script.compiled.drvPath) scripts;
  };
  app = flake.packages.${system}.app;
  graphs = {
    packages = paths flake.packages.${system};
    checks = paths flake.checks.${system};
  };
}
