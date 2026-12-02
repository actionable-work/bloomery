# Untimed preparation restores, mutates, regenerates, and evicts before timing.
{context}:
context.unitTests {
  name = "preparation";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-SCENARIOS-011"
    "REPOSITORY-BENCHMARKS-SCENARIOS-013"
    "REPOSITORY-BENCHMARKS-SCENARIOS-015"
    "REPOSITORY-BENCHMARKS-SCENARIOS-016"
    "REPOSITORY-BENCHMARKS-HARNESS-014"
  ];
  tests = ["PrepareTest" "MutationTest" "RegenerateTest" "EvictionTest"];
}
