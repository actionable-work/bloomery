# Edge field defaults.
{check}: {
  "core:lock-edge-default-name" = check "testLockEdgeWithoutExternNameBindsLibraryName" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-028"];
  };
  "core:lock-edge-default-kind" = check "testLockEdgeWithoutKindIsNormal" {
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-029"];
  };
}
