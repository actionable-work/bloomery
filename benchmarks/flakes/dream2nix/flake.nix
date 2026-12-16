{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    dream2nix = {
      url = "github:nix-community/dream2nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    workspace.url = "path:../../fixtures/standard";
  };

  outputs = {
    nixpkgs,
    dream2nix,
    workspace,
    ...
  }: let
    system = "x86_64-linux";
    src = workspace.lib.src;
    build = doCheck:
      dream2nix.lib.evalModules {
        packageSets.nixpkgs = nixpkgs.legacyPackages.${system};
        modules = [
          dream2nix.modules.dream2nix.rust-cargo-lock
          dream2nix.modules.dream2nix.rust-cargo-vendor
          dream2nix.modules.dream2nix.buildRustPackage
          ({lib, ...}: {
            paths = {
              projectRoot = src;
              projectRootFile = "flake.nix";
              package = "/crates/app";
            };
            name = lib.mkForce "app";
            version = lib.mkForce "0.1.0";
            mkDerivation = {inherit src doCheck;};
            package-func.args.cargoTestFlags = lib.mkForce "--workspace";
          })
        ];
      };
  in {
    packages.${system}.default = build false;
    checks.${system}.test = build true;
  };
}
