{
  pkgs,
  lib,
  workspace,
  checks,
}: let
  cli = workspace.devBinaries.bloomery;
  cutoff = name: map (p: p.drvPath) checks.${name}.bloomeryCutoff.inputs;
  # Project small variations of the repository without building any tools.
  project = paths: let
    tree = builtins.path {
      name = "docs-fixture";
      path = ../..;
      filter = path: _: let
        rel = lib.removePrefix (toString ../.. + "/") path;
      in
        builtins.elem rel ([".bloomery" ".bloomery/config.toml" ".bloomery/docs.manifest.toml"] ++ paths);
    };
  in
    (import ./validate-docs-consistency.nix {
      inherit pkgs workspace;
      root = tree;
    }).drvPath;
  base = project ["README.md"];
in
  assert base == project ["README.md" "Cargo.toml"];
  assert base != project [];
  assert base != project ["README.md" "docs" "docs/summary-formats.md"];
  assert base != project ["README.md" ".bloomery/specs" ".bloomery/specs/CLI" ".bloomery/specs/CLI/CHECK"];
  assert workspace.apps."bloomery:dev".program == "${cli}/bin/bloomery";
  assert lib.all (name: cutoff name == [cli.drvPath]) ["planning:ifd" "planning:snapshot-checkout" "isolation:binaries"];
  assert !(checks."isolation:config_scope" ? bloomeryCutoff);
  assert cutoff "core:validate-docs-consistency" == [workspace.packages.bloomery-docs-check.drvPath];
  assert cutoff "core:validate-docs-assets" == [workspace.packages.bloomery-docs.drvPath];
    pkgs.runCommand "bloomery-check-inputs" {
      passthru.bloomery = ["DOCS-CONSISTENCY-CHECK-005" "CLI-CHECK-CUTOFF-030" "NIXLIB-FLAKE-OUTPUTS-051"];
    } "touch $out"
