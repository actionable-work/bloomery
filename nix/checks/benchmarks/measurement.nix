# Timed runs use hyperfine on one system with fixed parallelism.
{context}:
context.unitTests {
  name = "measurement";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-001"
    "REPOSITORY-BENCHMARKS-HARNESS-004"
    "REPOSITORY-BENCHMARKS-HARNESS-007"
    "REPOSITORY-BENCHMARKS-HARNESS-015"
    "REPOSITORY-BENCHMARKS-HARNESS-036"
  ];
  tests = ["RunMatrixTest" "NixInputsTest" "RunBuilderTest" "ArgumentsTest"];
}
