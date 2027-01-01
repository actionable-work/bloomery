{
  pkgs,
  workspace,
  root ? ../..,
}: let
  source = import ./docs-source.nix {
    inherit root;
    inherit (pkgs) lib;
  };
  checker = workspace.packages."bloomery-docs-check";
in
  pkgs.runCommand "bloomery-validate-docs-consistency" {
    passthru.bloomeryCutoff.inputs = [checker];
    passthru.bloomery = [
      "DOCS-CONSISTENCY-CHECK-001"
      "DOCS-CONSISTENCY-CHECK-002"
      "DOCS-CONSISTENCY-CHECK-003"
      "DOCS-CONSISTENCY-CHECK-004"
    ];
  } ''
    ${checker}/bin/bloomery-docs-check --root ${source}
    mkdir "$out"
    echo "OK" > "$out/success"
  ''
