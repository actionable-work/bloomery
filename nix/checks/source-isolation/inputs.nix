{check}: {
  "isolation:path-dependencies" = check "path_dependencies" {passthru.bloomery = ["CLI-SYNC-LOCKS-056"];};
  "isolation:binaries" = check "binaries" {passthru.bloomery = ["NIX-SOURCES-IDENTITY-030" "NIX-SOURCES-IDENTITY-031"];};
  "isolation:test-only-errors" = check "test_only_errors" {
    needsCli = false;
    passthru.bloomery = ["NIX-SOURCES-FILESETS-026" "NIX-SOURCES-FILESETS-027"];
  };
}
