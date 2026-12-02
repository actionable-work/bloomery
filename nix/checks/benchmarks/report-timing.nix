# The report lists timing statistics, ratios, medians, and noise markers.
{context}:
context.reportCheck {
  name = "report-timing";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-HARNESS-003"
    "REPOSITORY-BENCHMARKS-RESULTS-002"
    "REPOSITORY-BENCHMARKS-RESULTS-012"
    "REPOSITORY-BENCHMARKS-RESULTS-013"
    "REPOSITORY-BENCHMARKS-HARNESS-043"
  ];
  script = ''
    grep -q "Ratio to Bloomery" "$report/current.md"
    grep -q "Median (s)" "$report/current.md"
    grep -q "~1.00x" "$report/current.md"
  '';
  tests = ["RatioTest" "LoadResultsTest"];
}
