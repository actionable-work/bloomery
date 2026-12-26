{check}: {
  "isolation:locks" = check "locks" {
    needsCli = false;
    passthru.bloomery = ["NIX-SOURCES-IDENTITY-021" "NIX-SOURCES-IDENTITY-022"];
  };
  "isolation:registry" = check "registry" {passthru.bloomery = ["NIX-SOURCES-IDENTITY-023"];};
  "isolation:members" = check "members" {passthru.bloomery = ["NIX-SOURCES-IDENTITY-015" "NIX-SOURCES-IDENTITY-024"];};
}
