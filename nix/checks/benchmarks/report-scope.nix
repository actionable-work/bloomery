# A run renders its report from only the exports it wrote.
{context}:
context.unitTests {
  name = "report-scope";
  passthru.bloomery = ["REPOSITORY-BENCHMARKS-HARNESS-038"];
  tests = ["CmdRunTest"];
}
