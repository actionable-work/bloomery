{check}: {
  "isolation:freshness" = check "freshness" {passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-033" "NIXLIB-GRAPH-RESOLUTION-034" "NIX-SOURCES-FILESETS-015"];};
  "isolation:targets" = check "targets" {passthru.bloomery = ["NIX-SOURCES-IDENTITY-014" "NIX-SOURCES-IDENTITY-025"];};
}
