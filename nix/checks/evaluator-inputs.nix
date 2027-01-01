# Runtime imports of mkWorkspace and the local build tools it bootstraps.
{lib}: let
  inherit (lib) fileset;
in
  fileset.unions [
    (fileset.fileFilter (file:
        !(lib.hasSuffix ".test.nix" file.name)
        && !(builtins.elem file.name ["tests.nix" "test-package.nix" "test-lock.nix"]))
      ../../lib)
    ../../packages/rust/bins/build-script
    ../../packages/rust/bins/dependency-policy
    ../../packages/rust/bins/test-runner
    ../../packages/rust/bins/topcoat-bundler
    ../../packages/rust/bins/unused-analyzer
    ../../packages/rust/libs/shared/semver
  ]
