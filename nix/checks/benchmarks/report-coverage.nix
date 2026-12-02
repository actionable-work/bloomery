# The report states each builder's check coverage and the recorded gaps.
{context}:
context.reportCheck {
  name = "report-coverage";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-RESULTS-008"
    "REPOSITORY-BENCHMARKS-RESULTS-011"
    "REPOSITORY-BENCHMARKS-MODES-011"
    "REPOSITORY-BENCHMARKS-MODES-014"
  ];
  script = ''
    grep -q "Check coverage" "$report/current.md"
    grep -q "per-crate" "$report/current.md"
    grep -qE "x\\*" "$report/current.md"
    grep -q "Recorded gaps" "$report/current.md"
    grep -q "| cargo2nix | stdenv cc | 16 | release | rust-overlay |" "$report/current.md"
  '';
}
