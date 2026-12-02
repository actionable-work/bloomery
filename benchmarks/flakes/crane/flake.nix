{
  description = "crane benchmark builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    workspace.url = "path:../../fixtures/standard";
    mode.url = "path:../../modes/idiomatic";
  };

  outputs = {
    nixpkgs,
    crane,
    workspace,
    mode,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = nixpkgs.legacyPackages.${system};
    equivalent = mode.lib.mode == "equivalent";
    craneLib = crane.mkLib pkgs;
    src = craneLib.cleanCargoSource workspace.lib.src;

    # crane's quick-start-workspace pattern: one shared dependency layer.
    commonArgs = {
      inherit src;
      strictDeps = true;
    };
    cargoArtifacts = craneLib.buildDepsOnly commonArgs;
    withArtifacts = commonArgs // {inherit cargoArtifacts;};

    # Tests run in their own check, as crane's workspace example does.
    app = craneLib.buildPackage (withArtifacts
      // {
        pname = "app";
        cargoExtraArgs = "--locked -p app";
        doCheck = false;
      });

    clippy = craneLib.cargoClippy (withArtifacts
      // {
        # The equivalent mode lints library and binary targets like Bloomery.
        cargoClippyExtraArgs =
          if equivalent
          then "-- --deny warnings"
          else "--all-targets -- --deny warnings";
      });

    doc = craneLib.cargoDoc (withArtifacts
      // {
        env.RUSTDOCFLAGS = "--deny warnings";
      });

    # nextest is crane's documented test runner; it skips doctests, so the
    # equivalent mode uses `cargo test` to match Bloomery's coverage.
    test =
      if equivalent
      then craneLib.cargoTest withArtifacts
      else
        craneLib.cargoNextest (withArtifacts
          // {
            cargoNextestExtraArgs = "--no-tests=pass";
          });
  in {
    packages.${system} = {default = app;};
    checks.${system} = {inherit app clippy doc test;};
    # What the report states about this builder in the selected mode. Coverage lists
    # name the checks that provide each kind of coverage.
    lib.benchmark = {
      coverage = {
        test = ["test"];
        clippy = ["clippy"];
        doc = ["doc"];
        doctest = pkgs.lib.optional equivalent "test";
      };
      granularity = "workspace";
      settings = {
        linker = "stdenv cc";
        codegenUnits = 16;
        tests = "release";
        toolchain = "nixpkgs";
      };
      gaps = [];
    };
  };
}
