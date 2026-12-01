# Context records, derived dependencies, and version handling.
{check}: {
  "core:lock-context-global-record" = check "testLockContextWithoutVariantUsesGlobalRecord" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-026"];
  };
  "core:lock-context-variant" = check "testLockContextVariantSelectsPackageVariant" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-027"];
  };
  "core:lock-dependency-projection" = check "testLockDependenciesDeriveFromEdgeProjection" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-030"];
  };
  "core:lock-version-three" = check "testLockVersionThreeIsReadUnchanged" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-031"];
  };
  "core:lock-missing-variant" = check "testLockMissingVariantSelectionFails" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-032"];
  };
}
