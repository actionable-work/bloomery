# The equivalent mode puts every builder on Cargo's release flags.
{context}: let
  inherit (context) lib read has flakeFor modes;
  modeConfig = read (modes + "/equivalent/bloomery-config.toml");
  config = builtins.fromTOML modeConfig;
  testProfile = config.build.profile.test or {};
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
          config.build.flags.rustc
          == ["-Cembed-bitcode=no"]
          && has (flakeFor "crate2nix") "defaultCodegenUnits = 16"
          && has (flakeFor "crate2nix") "-Cembed-bitcode=no";
      }
      {
        name = "Bloomery links with the stdenv linker";
        ok = lib.hasInfix "linker = \"system\"" modeConfig;
      }
      {
        name = "Bloomery compiles tests and their dependencies with the release profile";
        ok =
          config.checks.profile
          == "release"
          && config.build.flags.test == ["-Cembed-bitcode=no"]
          && testProfile
          == {
            codegenUnits = 16;
            debuginfo = 0;
            optLevel = 3;
            overflowChecks = false;
          };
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
