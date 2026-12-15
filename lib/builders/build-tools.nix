# Share one build-platform workspace across the builders. Tools depend only on
# ordinary packages, so running their own tests never recurses into checks.
{pkgs}: let
  workspace = import ../mk-workspace.nix {pkgs = pkgs.buildPackages;};
in
  (workspace {
    root = ../..;
    source.members = ["bloomery-test-runner" "bloomery-topcoat-bundler"];
    checks.enable = false;
    devShell.enable = false;
  }).packages
