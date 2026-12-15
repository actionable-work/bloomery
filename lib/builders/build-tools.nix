# Share one build-platform workspace across the builders. Tools depend only on
# ordinary packages, so running their own tests never recurses into checks.
{pkgs}: let
  # Scripts in tool dependencies (e.g. serde) must reuse this very
  # workspace. The std-only runner has no script or dependencies of its own.
  workspace = import ../mk-workspace.nix {
    pkgs = pkgs.buildPackages;
    inherit tools;
  };
  tools =
    (workspace {
      root = ../..;
      source.members = [
        "bloomery-build-script"
        "bloomery-dependency-policy"
        "bloomery-test-runner"
        "bloomery-topcoat-bundler"
        "bloomery-unused-analyzer"
      ];
      checks.enable = false;
      devShell.enable = false;
    }).packages;
in
  tools
  // {
    seededRunner = tools.bloomery-test-runner.overrideAttrs {
      postUnpack = ''
        mv src/process.rs src/ordinary.rs
        cp ${../../packages/rust/bins/test-runner/seeded/process.rs} src/process.rs
      '';
    };
  }
