{
  pkgs,
  lib ? pkgs.lib,
  tools ? import ./build-tools.nix {inherit pkgs;},
}: let
  topcoat = import ./topcoat-tool.nix {inherit pkgs tools;};
  linker = import ./linker.nix {inherit pkgs lib;};
in rec {
  buildCrateWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./crate.nix {inherit pkgs lib tools topcoat rustc stdenv mold lld useMold useLld defaultLinker;};

  buildBinWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./bin.nix {inherit pkgs lib tools topcoat rustc stdenv mold lld useMold useLld defaultLinker;};

  testCrateWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./test.nix {inherit pkgs lib tools rustc stdenv mold lld useMold useLld defaultLinker;};

  clippyCrateWith = {
    rustc ? pkgs.rustc,
    clippy ? pkgs.clippy,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./clippy.nix {inherit pkgs lib tools rustc clippy stdenv mold lld defaultLinker;};

  checkCrateWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./check.nix {inherit pkgs lib tools rustc stdenv mold lld defaultLinker;};

  unusedDependenciesCheckWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./unused-dependencies.nix {inherit pkgs lib tools rustc stdenv mold lld defaultLinker;};

  docCrateWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./doc.nix {inherit pkgs lib tools rustc stdenv mold lld defaultLinker;};

  doctestCrateWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./doctest.nix {inherit pkgs lib tools rustc stdenv mold lld useMold useLld defaultLinker;};

  optimizeToolsWith = {
    rustc ? pkgs.rustc,
  }:
    (import ./optimize.nix {inherit pkgs lib;}).resolveTools {inherit rustc;};

  optimizeBinWith = {
    rustc ? pkgs.rustc,
    stdenv ? pkgs.stdenv,
    mold ? pkgs.mold,
    lld ? pkgs.lld,
    useMold ? null,
    useLld ? null,
    defaultLinker ? linker.defaultFor {inherit stdenv useMold useLld;},
  }:
    import ./optimize.nix {inherit pkgs lib rustc stdenv mold lld useMold useLld defaultLinker;};

  policyTool = import ./policy-tool.nix {inherit pkgs tools;};
  dependencyPolicyCheck = import ./dependency-policy.nix {inherit pkgs lib;};
}
