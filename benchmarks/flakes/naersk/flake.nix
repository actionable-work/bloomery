{
  description = "naersk benchmark builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    naersk = {
      url = "github:nix-community/naersk";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    workspace.url = "path:../../fixtures/standard";
    mode.url = "path:../../modes/idiomatic";
  };

  outputs = {
    nixpkgs,
    naersk,
    workspace,
    mode,
    ...
  }: let
    system = "x86_64-linux";
    pkgs = nixpkgs.legacyPackages.${system};
    equivalent = mode.lib.mode == "equivalent";
    naerskLib = pkgs.callPackage naersk {};
    src = workspace.lib.src;

    # Each naersk derivation builds its own dependency layer first.
    app = naerskLib.buildPackage {
      inherit src;
      name = "app";
      cargoBuildOptions = opts: opts ++ ["-p" "app"];
    };
    test = naerskLib.buildPackage {
      inherit src;
      name = "workspace-test";
      mode = "test";
    };
    clippy = naerskLib.buildPackage {
      inherit src;
      name = "workspace-clippy";
      mode = "clippy";
    };
    doc = naerskLib.buildPackage {
      inherit src;
      name = "workspace-doc";
      doDoc = true;
      doDocFail = true;
      RUSTDOCFLAGS = "--deny warnings";
      cargoDocOptions = opts: opts ++ ["--no-deps"];
    };
  in {
    packages.${system} = {default = app;};
    checks.${system} =
      {inherit app clippy test;}
      // pkgs.lib.optionalAttrs equivalent {inherit doc;};
    # What the report states about this builder in the selected mode. Coverage lists
    # name the checks that provide each kind of coverage.
    lib.benchmark = {
      coverage = {
        test = ["test"];
        clippy = ["clippy"];
        doc = pkgs.lib.optional equivalent "doc";
        doctest = ["test"];
      };
      granularity = "workspace";
      settings = {
        linker = "stdenv cc";
        codegenUnits = 16;
        tests = "release";
        toolchain = "nixpkgs";
      };
      gaps = pkgs.lib.optional equivalent "naersk's doc check builds the workspace before running rustdoc.";
    };
  };
}
