# Share one build-platform workspace across the builders. Tools depend only on
# ordinary packages, so running their own tests never recurses into checks.
{
  pkgs,
  analysisSource ? ./analysis_pool.rs,
}: let
  # Scripts in tool dependencies (e.g. serde) must reuse this very
  # workspace to avoid recursively constructing the build tools.
  workspace = import ../mk-workspace.nix {
    pkgs = pkgs.buildPackages;
    inherit tools;
  };
  # Every crate, including the tool workspace, needs this bootstrap binary.
  build = pkgs.buildPackages;
  artifacts =
    build.runCommandCC "bloomery-artifacts" {
      nativeBuildInputs = [build.rustc];
      JQ = build.lib.getExe build.jq;
    } ''
      mkdir -p "$out/bin"
      rustc --edition=2024 -O ${./artifacts.rs} -o "$out/bin/bloomery-artifacts"
    '';
  toolWorkspace = workspace {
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
  };
  inherit (toolWorkspace) packages;
  # Selecting the bootstrap binary must not enumerate workspace packages.
  tools = {
    inherit artifacts;
    analysisPool =
      build.runCommandCC "bloomery-analysis-pool" {
        nativeBuildInputs = [build.rustc];
      } ''
        # Distinct directory inodes survive store deduplication.
        mkdir -p "$out/bin" "$out"/slots/{1..128}
        rustc --crate-name analysis_pool --edition=2024 -O ${analysisSource} -o "$out/bin/analysis-pool"
      '';
    inherit
      (packages)
      bloomery-build-script
      bloomery-dependency-policy
      bloomery-test-runner
      bloomery-topcoat-bundler
      bloomery-unused-analyzer
      default
      ;
    seededRunner = tools.bloomery-test-runner.overrideAttrs {
      postUnpack = ''
        mv src/process.rs src/ordinary.rs
        cp ${../../packages/rust/bins/test-runner/seeded/process.rs} src/process.rs
      '';
    };
  };
in
  tools
