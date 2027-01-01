{bloomery}: let
  unitTests = bloomery.tests.check;
  cases = builtins.attrValues (bloomery.tests.testCases or {});
  caseIds = builtins.concatMap (case: case.passthru.bloomery or []) cases;
  passthru.bloomery = [
    "CLI-CHECK-NIX-004"
    "CLI-CHECK-NIX-005"
    "CLI-INIT-TEMPLATES-012"
    "NIXLIB-FLAKE-CONFIGURATION-023"
    "NIXLIB-FLAKE-CONFIGURATION-024"
    "NIXLIB-FLAKE-OPTIONS-025"
  ];
in
  unitTests.overrideAttrs (old: {
    passthru = (old.passthru or {}) // {bloomery = (old.passthru.bloomery or []) ++ caseIds ++ passthru.bloomery;};
  })
