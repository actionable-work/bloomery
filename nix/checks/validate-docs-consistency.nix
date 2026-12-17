{
  pkgs,
  workspace,
  root ? ../..,
}: let
  inherit (pkgs.lib) fileset;
  # Include the documentation surfaces, feature tree and local link targets.
  source = fileset.toSource {
    inherit root;
    fileset = fileset.unions [
      (root + "/.bloomery/config.toml")
      (root + "/.bloomery/docs.manifest.toml")
      (root + "/.bloomery/specs")
      (fileset.fileFilter (file: file.hasExt "md") root)
      (fileset.fileFilter (file: file.name == "Cargo.toml") (root + "/tests"))
    ];
  };
  checker = workspace.packages."bloomery-docs-check";
in
  pkgs.runCommand "bloomery-validate-docs-consistency" {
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
