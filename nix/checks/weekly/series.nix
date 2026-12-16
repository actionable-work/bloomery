{
  pkgs,
  root,
}: let
  harness = root + "/benchmarks/harness";
in
  pkgs.runCommand "benchmark-series" {
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-WEEKLY-002"
      "REPOSITORY-BENCHMARKS-WEEKLY-004"
      "REPOSITORY-BENCHMARKS-WEEKLY-013"
      "REPOSITORY-BENCHMARKS-WEEKLY-016"
    ];
    nativeBuildInputs = [pkgs.python3];
  } ''
    PYTHONPATH=${harness} python3 -B - <<'PY'
    from pathlib import Path
    import json, report, harness, subprocess
    from unittest.mock import patch

    sample = Path("simple.dream2nix.no-change.check.json")
    wall = dict(count=3, mean=1.25, unit="second")
    sample.write_text(json.dumps(dict(schema_version=2, results=[dict(summary=dict(time_wall_clock=wall))])))
    results = report.load_results([sample])
    assert results[0]["runs"] == 3 and results[0]["mean"] == 1.25
    with patch.dict("os.environ", RUNNER_ENVIRONMENT="self-hosted", RUNNER_NAME="runner"), patch("subprocess.check_output", side_effect=["abc123", "Nix test"]):
        environment = harness.series_metadata()
    assert environment == dict(series_start="2026-12-15", runner_kind="self-hosted", runner_name="runner", nix_version="Nix test", bloomery_revision="abc123")
    with patch("subprocess.check_output", side_effect=[OSError(), "Nix test"]):
        assert harness.series_metadata()["bloomery_revision"] == "unknown"
    summary = report.render_current(report.build_meta(environment, {"dream2nix": "def456"}), results)
    for expected in [*environment.values(), "def456", "1.250 s", "workspace tests"]:
        assert expected in summary

    busy = subprocess.CompletedProcess(["nix"], 1, stderr="cannot delete path because it is still alive")
    with patch("time.sleep"), patch("subprocess.run", return_value=busy) as delete:
        try:
            harness.delete_outputs({str(sample)})
        except harness.StoreBusy:
            assert delete.call_count == 2
        else:
            raise AssertionError("expected a skip")

    fixture = dict(id="simple", path="fixture")
    scenario = dict(id="no-change", mutation="none", variants=["check"])
    repo = Path.cwd()
    Path("fixture").mkdir()
    Path("benchmarks/flakes/bloomery").mkdir(parents=True)
    Path("benchmarks/flakes/bloomery/flake.nix").touch()
    label = "simple.bloomery.no-change.check"
    def blocked(command, **kwargs):
        assert "--show-output" not in command
        Path(command[command.index("--export-json") + 1]).write_bytes(sample.read_bytes())
        (harness.result_log_dir(repo) / (label + ".skip")).write_text("still in use")
        raise subprocess.CalledProcessError(1, command)

    with (patch.dict("os.environ", CI="true"), patch("harness.find_repo", return_value=repo),
          patch("harness.load_catalog", return_value=dict(fixtures=[fixture], scenarios=[scenario])),
          patch("harness.series_metadata", return_value=environment),
          patch("harness.nixpkgs_revision", return_value="abc"),
          patch("harness.rust_version", return_value="test"),
          patch("harness.seed_builder_cache"), patch("report.collect_machine", return_value={}),
          patch("os.getloadavg", side_effect=[(1, 2, 3), (4, 5, 6)]),
          patch("subprocess.run", side_effect=blocked)):
        assert harness.main(["run"]) == 0
    directory = Path("benchmarks/results")
    run = json.loads((directory / "history.json").read_text())["runs"][0]
    assert run["results"] == []
    assert run["environment"]["concurrent_load_1m"][label] == dict(start=1, end=4)
    assert "still in use" in (directory / "current.md").read_text()
    assert not list((directory / "raw").glob("*.json"))
    PY
    touch "$out"
  ''
