{check}: {
  "isolation:freshness" = check "freshness" {passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-033" "NIXLIB-GRAPH-RESOLUTION-034" "NIX-SOURCES-FILESETS-015"];};
  "isolation:binaries" = check "binaries" {passthru.bloomery = ["NIX-SOURCES-IDENTITY-030" "NIX-SOURCES-IDENTITY-031"];};
}
