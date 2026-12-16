{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nix-cargo-integration = {
      url = "github:90-008/nix-cargo-integration";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    workspace.url = "path:../../fixtures/standard";
  };

  outputs = inputs @ {
    nix-cargo-integration,
    workspace,
    ...
  }:
    nix-cargo-integration.inputs.parts.lib.mkFlake {inherit inputs;} {
      imports = [nix-cargo-integration.flakeModule];
      systems = ["x86_64-linux"];
      perSystem = {config, ...}: {
        nci.projects.fixture.path = workspace.lib.src;
        nci.projects.fixture.export = false;
        # The separate member checks enable tests explicitly.
        nci.projects.fixture.profiles.release.runTests = false;
        nci.toolchains.mkBuild = pkgs:
          pkgs.symlinkJoin {
            name = "benchmark-rust";
            paths = [pkgs.rustc pkgs.cargo];
          };
        packages.default = config.nci.outputs.app.packages.release;
        checks =
          builtins.mapAttrs (_: crate: crate.check)
          (builtins.removeAttrs config.nci.outputs ["fixture"]);
      };
    };
}
