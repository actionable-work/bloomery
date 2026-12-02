{
  description = "Bloomery benchmark builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    bloomery = {
      url = "path:../../../";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    workspace.url = "path:../../fixtures/standard";
    # Bloomery takes its mode settings from the fixture config, which the
    # harness replaces with the mode's bloomery-config.toml.
    mode.url = "path:../../modes/idiomatic";
  };

  outputs = {
    nixpkgs,
    bloomery,
    workspace,
    mode,
    ...
  }: let
    lib = nixpkgs.lib;
    equivalent = mode.lib.mode == "equivalent";
    flake = bloomery.mkFlake {
      inherit nixpkgs;
      root = workspace.lib.src;
      systems = ["x86_64-linux"];
    };
    checkNames = lib.attrNames (flake.checks.x86_64-linux or {});
    withSuffix = suffix: builtins.filter (lib.hasSuffix suffix) checkNames;
  in
    flake
    // {
      # What the report states about this builder in the selected mode. Coverage
      # lists name the per-crate checks that provide each kind of coverage.
      lib =
        (flake.lib or {})
        // {
          benchmark = {
            coverage = {
              test = withSuffix ":test";
              clippy = withSuffix ":clippy";
              doc = withSuffix ":doc";
              doctest = withSuffix ":doctest";
            };
            granularity = "per-crate";
            settings = {
              linker =
                if equivalent
                then "stdenv cc"
                else "lld";
              codegenUnits = 16;
              tests =
                if equivalent
                then "release"
                else "opt-level 0";
              toolchain = "nixpkgs";
            };
            gaps = ["Bloomery also runs its treefmt and lock-consistency checks."];
          };
        };
    };
}
