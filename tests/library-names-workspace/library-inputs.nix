{
  pkgs,
  first,
  version,
  source,
}: let
  failure = crate: src: pkgs.testers.testBuildFailure (crate.overrideAttrs {inherit src;});
  wrong = failure first (source "other" "1.0.0" "pub fn value() {}");
  missing = failure (version true "0.1.0") (pkgs.linkFarm "missing-library" [
    {
      name = "Cargo.toml";
      path = ./crates/different-name/Cargo.toml;
    }
  ]);
in
  pkgs.runCommand "validate-library-inputs" {
    passthru.bloomery = ["NIX-SOURCES-FILESETS-020" "NIX-SOURCES-FILESETS-021"];
  } ''
    grep -F "Expected package different-name, found other" ${wrong}/testBuildFailure.log
    grep -F "Missing library src/lib.rs for different-name" ${missing}/testBuildFailure.log
    touch "$out"
  ''
