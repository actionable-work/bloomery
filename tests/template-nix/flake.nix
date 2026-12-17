{
  description = "template_nix: a Bloomery Nix workspace";

  inputs = {
    bloomery.url = "github:actionable-work/bloomery";
    nixpkgs.follows = "bloomery/nixpkgs";
  };

  outputs = {
    nixpkgs,
    bloomery,
    ...
  }:
    bloomery.mkFlake {
      inherit nixpkgs;
      root = ./.;
      extraOutputs = {eachSystem, ...}: {
        checks = eachSystem (system: import ./greeting.test.nix nixpkgs.legacyPackages.${system});
      };
    };
}
