# The report and history separate modes and fixtures and describe every test case.
{context}:
context.reportCheck {
  name = "report-sections";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-RESULTS-007"
    "REPOSITORY-BENCHMARKS-RESULTS-009"
    "REPOSITORY-BENCHMARKS-RESULTS-010"
    "REPOSITORY-BENCHMARKS-MODES-012"
    "REPOSITORY-BENCHMARKS-MODES-015"
  ];
  script = ''
    for line in "#### simple" "### Details" "Single binary and one library" "## Test cases" \
      "Unmodified workspace build." "## Mode: idiomatic" "## Mode: equivalent" \
      "### Feature matrix" "### Compiler settings" "### Summary"; do
      grep -qF -- "$line" "$report/current.md"
    done
    python3 - <<'PY'
    import json, os

    entry = json.load(open(os.environ["report"] + "/history.once.json"))["runs"][0]
    assert {item["mode"] for item in entry["results"]} == {"idiomatic", "equivalent"}, entry
    PY
  '';
}
