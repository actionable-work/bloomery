# One warm, offline store is seeded once and scenario outputs are evicted.
{context}:
context.unitTests {
  name = "store";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-005"
    "REPOSITORY-BENCHMARKS-HARNESS-006"
    "REPOSITORY-BENCHMARKS-HARNESS-011"
    "REPOSITORY-BENCHMARKS-HARNESS-016"
    "REPOSITORY-BENCHMARKS-HARNESS-028"
  ];
  tests = ["NixInputsTest" "EvictionTest" "RunMatrixTest" "SeedTest" "RunBuilderTest"];
}
