{check}: {
  "isolation:test-only-fileset" = check "test_only_fileset" {
    passthru.bloomery = [
      "NIX-SOURCES-FILESETS-023"
      "NIX-SOURCES-FILESETS-024"
      "NIX-SOURCES-FILESETS-025"
      "NIXLIB-FLAKE-OPTIONS-031"
      "NIXLIB-FLAKE-OUTPUTS-050"
    ];
  };
}
