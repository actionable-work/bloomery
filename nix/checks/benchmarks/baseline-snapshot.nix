# Fixture baselines survive interrupted runs, adopt deliberate edits, and refresh on request.
{context}:
context.unitTests {
  name = "baseline-snapshot";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-017"
    "REPOSITORY-BENCHMARKS-HARNESS-018"
    "REPOSITORY-BENCHMARKS-HARNESS-019"
    "REPOSITORY-BENCHMARKS-HARNESS-037"
  ];
  tests = ["BaselineSnapshotTest" "FixtureEditTest"];
}
