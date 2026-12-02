{
  description = "crate2nix benchmark builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crate2nix = {
      url = "github:nix-community/crate2nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    workspace.url = "path:../../fixtures/standard";
    mode.url = "path:../../modes/idiomatic";
  };

  outputs = {
    nixpkgs,
    crate2nix,
    workspace,
    mode,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = nixpkgs.legacyPackages.${system};
    lib = pkgs.lib;
    equivalent = mode.lib.mode == "equivalent";

    # Extends every buildRustCrate call with extra crate attributes. The wrapper
    # keeps `.override`, which crate2nix uses for crate overrides.
    withCrateArgs = extend: buildRustCrate: {
      __functor = _: crate: buildRustCrate (crate // extend crate);
      override = args: withCrateArgs extend (buildRustCrate.override args);
    };
    # Cargo's release flags: 16 codegen units and no embedded bitcode.
    releaseRustCrate = pkgs:
      withCrateArgs (crate: {extraRustcOpts = (crate.extraRustcOpts or []) ++ ["-Cembed-bitcode=no"];})
      (pkgs.buildRustCrate.override {defaultCodegenUnits = 16;});
    baseRustCrate = pkgs:
      if equivalent
      then releaseRustCrate pkgs
      else pkgs.buildRustCrate;
    cargoNixWith = buildRustCrateForPkgs:
      import (workspace.lib.src + "/crate2nix.Cargo.gen") {inherit pkgs buildRustCrateForPkgs;};
    cargoNix = cargoNixWith baseRustCrate;
    app = cargoNix.workspaceMembers.app.build;

    members = lib.attrNames cargoNix.workspaceMembers;
    perMember = suffix: check:
      lib.listToAttrs (map (name: lib.nameValuePair "${name}-${suffix}" (check name cargoNix.workspaceMembers.${name}.build)) members);
    tests = perMember "test" (_: build: build.override {runTests = true;});
    # nixpkgs buildRustCrate lints a crate with clippy-driver via `useClippy`,
    # which it reads from the crate attributes rather than `crateOverrides`.
    clippyNix = cargoNixWith (pkgs:
      withCrateArgs (crate:
        lib.optionalAttrs (builtins.elem crate.crateName members) {
          useClippy = true;
          capLints = "forbid";
          extraRustcOpts = (crate.extraRustcOpts or []) ++ ["-Dwarnings"];
        })
      (baseRustCrate pkgs));
    clippy = lib.listToAttrs (map (name: lib.nameValuePair "${name}-clippy" clippyNix.workspaceMembers.${name}.build) members);
  in {
    packages.${system} = {default = app;};
    checks.${system} =
      {inherit app;}
      // tests
      // lib.optionalAttrs equivalent clippy;
    # What the report states about this builder in the selected mode. Coverage lists
    # name the checks that provide each kind of coverage.
    lib.benchmark = {
      coverage = {
        test = lib.attrNames tests;
        clippy = lib.optionals equivalent (lib.attrNames clippy);
        doc = [];
        doctest = [];
      };
      granularity = "per-crate";
      settings = {
        linker = "stdenv cc";
        codegenUnits =
          if equivalent
          then 16
          else 1;
        tests = "release";
        toolchain = "nixpkgs";
      };
      gaps = [];
    };
    apps.${system}.generate = {
      type = "app";
      program = "${crate2nix.packages.${system}.default}/bin/crate2nix";
    };
  };
}
