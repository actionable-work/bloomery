# Seeded baselines are GC-rooted, and eviction stays inside the scenario's change.
{context}:
context.unitTests {
  name = "store-protection";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-044"
    "REPOSITORY-BENCHMARKS-HARNESS-045"
    "REPOSITORY-BENCHMARKS-HARNESS-046"
  ];
  tests = ["BaselineRootsTest" "EvictionTest" "CmdRunTest"];
}
