# Fixture-scoped scenarios and lock-only mutations stay within their declarations.
{context}:
context.unitTests {
  name = "scenario-scope";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-SCENARIOS-022"
    "REPOSITORY-BENCHMARKS-SCENARIOS-023"
  ];
  tests = ["ScenarioFixturesTest" "RegistryLockTest"];
}
