{
  description = "nixpkgs rustPlatform benchmark builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    workspace.url = "path:../../fixtures/standard";
    mode.url = "path:../../modes/idiomatic";
  };

  outputs = {
    nixpkgs,
    workspace,
    mode,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = nixpkgs.legacyPackages.${system};
    equivalent = mode.lib.mode == "equivalent";
    src = workspace.lib.src;
    common = {
      version = "0.1.0";
      inherit src;
      cargoLock.lockFile = "${src}/Cargo.lock";
    };

    # The nixpkgs convention runs the package's tests in its check phase; the
    # equivalent mode moves them to a separate check.
    app = pkgs.rustPlatform.buildRustPackage (common
      // {
        pname = "app";
        cargoBuildFlags = ["-p" "app"];
        cargoTestFlags = ["--workspace"];
        doCheck = !equivalent;
      });
    # Only the check phase runs, so the test check pays no separate release build.
    test = pkgs.rustPlatform.buildRustPackage (common
      // {
        pname = "workspace-test";
        cargoTestFlags = ["--workspace"];
        dontBuild = true;
        installPhase = "touch $out";
      });
  in {
    packages.${system} = {default = app;};
    checks.${system} =
      {inherit app;}
      // pkgs.lib.optionalAttrs equivalent {inherit test;};
    # What the report states about this builder in the selected mode. Coverage lists
    # name the checks that provide each kind of coverage.
    lib.benchmark = let
      testCheck =
        if equivalent
        then "test"
        else "app";
    in {
      coverage = {
        test = [testCheck];
        clippy = [];
        doc = [];
        doctest = [testCheck];
      };
      granularity = "workspace";
      settings = {
        linker = "stdenv cc";
        codegenUnits = 16;
        tests = "release";
        toolchain = "nixpkgs";
      };
      gaps =
        pkgs.lib.optional (!equivalent)
        "rustPlatform's package build also runs the workspace tests, following the nixpkgs default.";
    };
  };
}
