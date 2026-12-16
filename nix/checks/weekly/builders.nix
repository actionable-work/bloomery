{
  pkgs,
  root,
}: let
  harness = root + "/benchmarks/harness";
  flakes = root + "/benchmarks/flakes";
in
  pkgs.runCommand "benchmark-builders" {
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-010"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-011"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-012"
      "REPOSITORY-BENCHMARKS-WEEKLY-001"
      "REPOSITORY-BENCHMARKS-WEEKLY-003"
    ];
    nativeBuildInputs = [pkgs.python3];
  } ''
    mkdir benchmarks
    ln -s ${harness} benchmarks/harness
    ln -s ${flakes} benchmarks/flakes
    ln -s ${root + "/flake.lock"} flake.lock
    PYTHONPATH=${harness} python3 -B - <<'PY'
    import json
    from pathlib import Path
    import harness, report
    from unittest.mock import patch

    repo = Path.cwd()
    for fixture in harness.load_catalog(repo)["fixtures"]:
        with patch("subprocess.check_output", return_value=fixture["stdout"] + "\n") as run:
            harness.verify_app(repo, fixture, "test")
            assert run.call_args.args[0] == [repo / "bin/app"]
            run.return_value = "unexpected output"
            try:
                harness.verify_app(repo, fixture, "test")
            except RuntimeError:
                pass
            else:
                raise AssertionError("accepted the wrong app output")
    builders = harness.select_builders(repo, [])
    assert set(builders) == set(report.CHECK_COVERAGE) == set(report.FEATURE_MATRIX)
    for builder in ["dream2nix", "nix-cargo-integration"]:
        assert harness.select_builders(repo, [builder]) == [builder]
        flake = repo / "benchmarks/flakes" / builder
        source = (flake / "flake.nix").read_text()
        assert "workspace.lib.src" in source and "checks" in source
        assert ("buildRustPackage" if builder == "dream2nix" else "nci.outputs.app.packages.release") in source
        lock = json.loads((flake / "flake.lock").read_text())
        assert harness.run_revisions(repo, [builder]) == {builder: lock["nodes"][builder]["locked"]["rev"]}
    assert harness.run_revisions(repo, builders)["rustPlatform"] == harness.nixpkgs_revision(repo)
    PY
    touch "$out"
  ''
