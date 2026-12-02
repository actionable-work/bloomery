# Built derivations are parsed from command output and normalized for comparison.
{context}:
context.unitTests {
  name = "derivation-log";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-027"
    "REPOSITORY-BENCHMARKS-HARNESS-029"
  ];
  tests = ["BuiltDerivationsTest"];
}
