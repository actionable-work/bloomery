# Each run regenerates current.md and appends one history entry per mode set.
{context}:
context.reportCheck {
  name = "report-history";
  passthru.bloomery = [
    "REPOSITORY-BENCHMARKS-RESULTS-001"
    "REPOSITORY-BENCHMARKS-RESULTS-004"
    "REPOSITORY-BENCHMARKS-RESULTS-005"
    "REPOSITORY-BENCHMARKS-RESULTS-006"
    "REPOSITORY-BENCHMARKS-MODES-013"
  ];
  script = ''
    test -f "$report/current.md"
    python3 - <<'PY'
    import json, os

    report = os.environ["report"]
    once = json.load(open(f"{report}/history.once.json"))["runs"]
    twice = json.load(open(f"{report}/history.json"))["runs"]
    assert len(once) == 1 and len(twice) == 2, (once, twice)
    assert twice[0] == once[0], "earlier entries are rewritten"
    entry = once[0]
    for key in ("timestamp", "machine", "environment", "results"):
        assert key in entry, key
    assert entry["machine"]["cpu_model"] == "Benchmark CPU Model", entry
    assert entry["machine"]["memory_bytes"] > 0, entry
    assert entry["environment"]["max_jobs"] == 1, entry
    assert set(entry["environment"]["modes"]) == {"idiomatic", "equivalent"}, entry
    PY
  '';
}
