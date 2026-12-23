{
  description = "bloomery links metadata and crate type integration workspace";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    bloomery.url = "path:../..";
  };

  outputs = {
    nixpkgs,
    bloomery,
    ...
  }:
    bloomery.mkFlake {
      inherit nixpkgs;
      root = ./.;
      # The crate has no documentation example; the check stays so its crate
      # types are still exercised through rustdoc.
      overrides.types-lib.alwaysDoctest = true;
      extraOutputs = import ./checks.nix {inherit nixpkgs;};
    };
}
