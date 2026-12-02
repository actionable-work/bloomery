# Lock regeneration outside the declared lock changes fails preparation.
{context}:
context.unitTests {
  name = "lock-guard";
  passthru.bloomery = ["REPOSITORY-BENCHMARKS-HARNESS-031"];
  tests = ["LockChangesTest"];
}
