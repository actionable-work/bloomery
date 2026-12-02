# The mode's complete Bloomery config replaces the restored fixture config.
{context}:
context.unitTests {
  name = "mode-config";
  passthru.bloomery = ["REPOSITORY-BENCHMARKS-MODES-004"];
  tests = ["ModeConfigTest"];
}
