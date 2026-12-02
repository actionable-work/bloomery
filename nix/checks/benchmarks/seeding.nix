# Seeding warms exactly what the selected scenarios and their generators need.
{context}:
context.unitTests {
  name = "seeding";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-039"
    "REPOSITORY-BENCHMARKS-HARNESS-040"
    "REPOSITORY-BENCHMARKS-HARNESS-047"
  ];
  tests = ["SeedTest" "RunMatrixTest" "NixInputsTest"];
}
