{
  description = "cargo2nix benchmark builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    cargo2nix = {
      url = "github:cargo2nix/cargo2nix";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.rust-overlay.follows = "rust-overlay";
    };
    workspace.url = "path:../../fixtures/standard";
    mode.url = "path:../../modes/idiomatic";
  };

  outputs = {
    nixpkgs,
    cargo2nix,
    workspace,
    mode,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = import nixpkgs {
      inherit system;
      overlays = [cargo2nix.overlays.default];
    };
    lib = pkgs.lib;
    equivalent = mode.lib.mode == "equivalent";

    # cargo2nix documents rust-overlay toolchains; it is pinned to the nixpkgs
    # rustc version. The equivalent mode uses the nixpkgs binaries themselves.
    overlayToolchain =
      pkgs.rust-bin.stable.${pkgs.rustc.version}.minimal
      or (throw "rust-overlay has no rustc ${pkgs.rustc.version}; run `nix flake update rust-overlay` in benchmarks/flakes/cargo2nix");
    nixpkgsToolchain = pkgs.symlinkJoin {
      name = "rust-toolchain-${pkgs.rustc.version}";
      paths = [pkgs.rustc pkgs.cargo];
      passthru.version = pkgs.rustc.version;
    };
    rustPkgs = pkgs.rustBuilder.makePackageSet {
      rustToolchain =
        if equivalent
        then nixpkgsToolchain
        else overlayToolchain;
      packageFun = import (workspace.lib.src + "/cargo2nix.Cargo.gen");
    };
    app = rustPkgs.workspace.app {};

    members = lib.attrNames rustPkgs.workspace;
    perMember = suffix: check:
      lib.listToAttrs (map (name: lib.nameValuePair "${name}-${suffix}" (check rustPkgs.workspace.${name})) members);
    tests = perMember "test" (crate: pkgs.rustBuilder.runTests crate {});
  in {
    packages.${system} = {default = app;};
    checks.${system} = {inherit app;} // tests;
    # What the report states about this builder in the selected mode. Coverage lists
    # name the checks that provide each kind of coverage.
    lib.benchmark = {
      coverage = {
        test = lib.attrNames tests;
        clippy = [];
        doc = [];
        doctest = [];
      };
      granularity = "per-crate";
      settings = {
        linker = "stdenv cc";
        codegenUnits = 16;
        tests = "release";
        toolchain =
          if equivalent
          then "nixpkgs"
          else "rust-overlay";
      };
      gaps = [];
    };
    apps.${system}.generate = {
      type = "app";
      program = "${cargo2nix.packages.${system}.default}/bin/cargo2nix";
    };
  };
}
