# The equivalent mode puts every builder on Cargo's release flags.
{context}: let
  inherit (context) lib read has flakeFor modes;
  modeConfig = read (modes + "/equivalent/bloomery-config.toml");
in
  context.contract {
    name = "equivalent-mode";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-MODES-006"
      "REPOSITORY-BENCHMARKS-MODES-007"
      "REPOSITORY-BENCHMARKS-MODES-008"
      "REPOSITORY-BENCHMARKS-MODES-009"
      "REPOSITORY-BENCHMARKS-MODES-010"
    ];
    assertions = [
      {
        name = "Bloomery and crate2nix use Cargo release codegen flags";
        ok =
          lib.hasInfix "rustc = [\"-Cembed-bitcode=no\", \"-Copt-level=3\"]" modeConfig
          && has (flakeFor "crate2nix") "defaultCodegenUnits = 16"
          && has (flakeFor "crate2nix") "-Cembed-bitcode=no";
      }
      {
        name = "Bloomery links with the stdenv linker";
        ok = lib.hasInfix "linker = \"system\"" modeConfig;
      }
      {
        name = "Bloomery compiles tests with release flags";
        ok = lib.hasInfix "test = [\"-Cembed-bitcode=no\", \"-Copt-level=3\"]" modeConfig;
      }
      {
        name = "cargo2nix uses the nixpkgs toolchain";
        ok = has (flakeFor "cargo2nix") "paths = [pkgs.rustc pkgs.cargo]";
      }
      {
        name = "package builds do not run tests";
        ok = has (flakeFor "crane") "doCheck = false" && has (flakeFor "rustPlatform") "doCheck = !equivalent";
      }
    ];
  }
