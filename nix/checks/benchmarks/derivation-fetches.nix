# Fixed-output fetches never count as built derivations.
{context}:
context.unitTests {
  name = "derivation-fetches";
  passthru.bloomery = ["REPOSITORY-BENCHMARKS-HARNESS-048"];
  tests = ["FixedOutputExpectationsTest"];
}
