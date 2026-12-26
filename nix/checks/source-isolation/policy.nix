{check}: {
  "isolation:config_scope" = check "config_scope" {
    needsCli = false;
    passthru.bloomery = ["NIX-SOURCES-IDENTITY-016" "NIX-SOURCES-IDENTITY-017" "NIX-SOURCES-IDENTITY-018"];
  };
  "isolation:profiles" = check "profiles" {passthru.bloomery = ["NIX-SOURCES-IDENTITY-019" "NIX-SOURCES-IDENTITY-020"];};
}
