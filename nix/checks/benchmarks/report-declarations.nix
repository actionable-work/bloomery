# The report renders coverage and settings from the recorded declarations.
{context}:
context.reportCheck {
  name = "report-declarations";
  passthru.bloomery = ["REPOSITORY-BENCHMARKS-RESULTS-014"];
  script = ''
    grep -q "| bloomery | lld | 16 | opt-level 0 | nixpkgs |" "$report/current.md"
    grep -q "cargo2nix runs no clippy, docs, or doctests." "$report/current.md"
  '';
  tests = ["DeclarationReportTest"];
}
