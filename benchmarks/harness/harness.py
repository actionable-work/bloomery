#!/usr/bin/env python3
"""Drive the Bloomery benchmark subflakes with hyperfine.

The harness snapshots each fixture workspace. Preparation (untimed) restores the
baseline, applies one scenario mutation with synchronized locks, regenerates
crate2nix inputs and evicts changed outputs. The timed command only runs the
builder. Reporting is delegated to ``report.py``.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
import traceback
import uuid
from pathlib import Path

import report


def find_repo() -> Path:
    repo = Path.cwd()
    if not (repo / "flake.nix").is_file() or not (repo / "benchmarks").is_dir():
        raise SystemExit("run the benchmark from the repository root")
    return repo


def load_catalog(repo: Path) -> dict:
    return json.loads((repo / "benchmarks/harness/scenarios.json").read_text())


def fixture_path(repo: Path, fixture: dict) -> Path:
    return repo / fixture["path"]


def baseline(repo: Path, fixture: dict) -> Path:
    return repo / "benchmarks/.work" / f"baseline-{fixture['id']}"


def select_fixtures(catalog: dict, requested: list[str]) -> list[dict]:
    fixtures = catalog["fixtures"]
    if not requested:
        return fixtures
    known = {fixture["id"] for fixture in fixtures}
    unknown = [name for name in requested if name not in known]
    if unknown:
        raise SystemExit(f"unknown fixture(s): {', '.join(unknown)}")
    return [fixture for fixture in fixtures if fixture["id"] in requested]


def select_builders(repo: Path, requested: list[str]) -> list[str]:
    available = sorted(
        path.name for path in (repo / "benchmarks/flakes").iterdir() if (path / "flake.nix").is_file()
    )
    if not requested:
        return available
    unknown = [name for name in requested if name not in available]
    if unknown:
        raise SystemExit(f"unknown builder(s): {', '.join(unknown)}")
    return requested


def select_scenarios(catalog: dict, requested: list[str]) -> list[dict]:
    scenarios = catalog["scenarios"]
    if not requested:
        return scenarios
    known = {scenario["id"] for scenario in scenarios}
    unknown = [name for name in requested if name not in known]
    if unknown:
        raise SystemExit(f"unknown scenario(s): {', '.join(unknown)}")
    return [scenario for scenario in scenarios if scenario["id"] in requested]


def locked_revision(lock: Path, name: str) -> str:
    data = json.loads(lock.read_text())
    nodes = data["nodes"]
    return nodes[nodes[data["root"]]["inputs"][name]]["locked"]["rev"]


def nixpkgs_revision(repo: Path) -> str:
    return locked_revision(repo / "flake.lock", "nixpkgs")


def run_revisions(repo: Path, builders: list[str]) -> dict:
    return {
        builder: (
            nixpkgs_revision(repo)
            if builder == "rustPlatform"
            else locked_revision(repo / "benchmarks/flakes" / builder / "flake.lock", builder)
        )
        for builder in builders
        if builder != "bloomery"
    }


def series_metadata() -> dict:
    try:
        revision = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], text=True, stderr=subprocess.DEVNULL
        ).strip()
    except (OSError, subprocess.CalledProcessError):
        revision = "unknown"
    return {
        "series_start": "2026-12-15",
        "bloomery_revision": revision,
        "runner_name": os.environ.get("RUNNER_NAME", "unknown"),
        "nix_version": subprocess.check_output(["nix", "--version"], text=True).strip(),
        "runner_kind": os.environ.get("RUNNER_ENVIRONMENT", "local"),
    }


def rust_version() -> str:
    try:
        return subprocess.run(
            ["rustc", "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def snapshot_baseline(repo: Path, fixture: dict) -> None:
    target = baseline(repo, fixture)
    shutil.rmtree(target, ignore_errors=True)
    shutil.copytree(
        fixture_path(repo, fixture),
        target,
        ignore=shutil.ignore_patterns("target", ".work"),
    )


def reset_workspace(repo: Path, fixture: dict) -> None:
    target = fixture_path(repo, fixture)
    shutil.rmtree(target)
    shutil.copytree(baseline(repo, fixture), target)


def restore_baseline(repo: Path, fixture: dict, refresh: bool = False) -> None:
    """Restore the fixture from its baseline snapshot.

    The snapshot is created from the fixture the first time it is needed, or
    when ``refresh`` is set. A normal run never overwrites an existing snapshot,
    so a mutation left behind by an interrupted run cannot corrupt the baseline.
    """
    if refresh or not baseline(repo, fixture).is_dir():
        snapshot_baseline(repo, fixture)
    reset_workspace(repo, fixture)


def regenerate_derived(repo: Path, fixture: dict, scenario: dict, log_path: Path) -> None:
    """Apply the same reviewed manifest, Cargo.lock and bloomery.lock edits as the gate."""
    space = fixture_path(repo, fixture)
    patch = repo / "benchmarks/quick" / f"{fixture['id']}-{scenario['mutation']}.patch"
    run_logged(log_path, ["patch", "-p1", "--fuzz=0", "-i", str(patch)], space, check=True)


def regenerate_codegen(repo: Path, fixture: dict, log_path: Path) -> None:
    """Regenerate codegen builder inputs after a dependency mutation."""
    space = fixture_path(repo, fixture)
    cargo_nix = space / "Cargo.nix"
    cargo_nix.unlink(missing_ok=True)
    revision = run_revisions(repo, ["crate2nix"])["crate2nix"]
    command = ["nix", "run", f"github:nix-community/crate2nix/{revision}", "--", "generate"]
    run_logged(log_path, command, space, check=True)
    cargo_nix.replace(space / "crate2nix.Cargo.gen")


def _nix_lines(command: list[str]) -> list[str]:
    result = subprocess.run(command, capture_output=True, text=True, check=True)
    return result.stdout.split()


def _eval_raw(repo: Path, flake: str, attr: str, common: list[str]) -> str:
    return subprocess.run(
        ["nix", "eval", "--raw", f"{flake}#{attr}", *common],
        cwd=repo,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def _eval_common(repo: Path, fixture: dict) -> list[str]:
    return [
        "--override-input",
        "nixpkgs",
        nixpkgs_input(nixpkgs_revision(repo)),
        "--override-input",
        "workspace",
        f"path:{fixture_path(repo, fixture)}",
        "--no-write-lock-file",
        *nix_no_substituters(),
    ]


def nixpkgs_input(rev: str) -> str:
    return f"github:NixOS/nixpkgs/{rev}"


def nix_no_substituters() -> list[str]:
    """Disable substituters so timed builds must build evicted outputs locally."""
    return ["--option", "substituters", ""]


def result_log_dir(repo: Path) -> Path:
    return repo / "benchmarks/results/logs"


def announce(message: str) -> None:
    """Write progress to stderr and, when available, the console."""
    line = f"{message}\n"
    sys.stderr.write(line)
    sys.stderr.flush()
    try:
        with open("/dev/console", "w") as console:
            console.write(line)
    except OSError:
        pass


def built_derivations(output: str) -> list[str]:
    """Extract the derivations Nix reported building, in order and deduplicated."""
    seen: dict[str, None] = {}
    for match in re.finditer(r"building '([^']+\.drv)'", output):
        seen.setdefault(match.group(1), None)
    return list(seen)


def derivation_name(derivation: str) -> str:
    """Reduce a derivation path to its stable name."""
    name = derivation.rsplit("/", 1)[-1]
    if name.endswith(".drv"):
        name = name[: -len(".drv")]
    return re.sub(r"^[0-9a-z]{32}-", "", name)


def normalized_derivations(derivations: list[str]) -> list[str]:
    return sorted({derivation_name(derivation) for derivation in derivations})


def derivations_file(repo: Path) -> Path:
    return repo / "benchmarks/harness/derivations.json"


def expected_derivations(
    repo: Path, fixture_id: str, builder: str, scenario_id: str, variant: str
) -> list[str] | None:
    path = derivations_file(repo)
    if not path.exists():
        return None
    data = json.loads(path.read_text())
    return (
        data.get(fixture_id, {})
        .get(builder, {})
        .get(scenario_id, {})
        .get(variant)
    )


def record_derivations(
    repo: Path,
    fixture_id: str,
    builder: str,
    scenario_id: str,
    variant: str,
    names: list[str],
) -> None:
    path = derivations_file(repo)
    data = json.loads(path.read_text()) if path.exists() else {}
    data.setdefault(fixture_id, {}).setdefault(builder, {}).setdefault(scenario_id, {})[
        variant
    ] = names
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def run_logged(
    log_path: Path,
    command: list[str],
    cwd: Path,
    *,
    check: bool,
    append: bool = True,
) -> str:
    """Run a command and append its output to ``log_path``."""
    result = subprocess.run(command, cwd=cwd, capture_output=True, text=True, check=False)
    output = result.stdout + result.stderr
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with log_path.open("a" if append else "w") as log:
        log.write(f"$ {' '.join(command)}\n{output}\n")
    if check and result.returncode != 0:
        sys.stderr.write(output)
        raise subprocess.CalledProcessError(
            result.returncode, command, result.stdout, result.stderr
        )
    return output


def target_derivations(
    repo: Path, fixture: dict, builder: str, variant: str, args: argparse.Namespace
) -> list[str]:
    """Return the derivation paths the variant would build."""
    flake = flake_ref(repo, builder)
    common = _eval_common(repo, fixture)
    if variant == "build":
        return [_eval_raw(repo, flake, f"packages.{args.system}.default.drvPath", common)]
    result = subprocess.check_output(
        [
            "nix", "eval", "--json", f"{flake}#checks.{args.system}", *common,
            "--apply", "checks: map (drv: drv.drvPath) (builtins.attrValues checks)",
        ],
        cwd=repo, text=True,
    )
    return json.loads(result)


def _closure_derivations(drv_paths: list[str]) -> set[str]:
    """All derivations in the closure of the given derivations."""
    return {
        path for path in _nix_lines(["nix-store", "-qR", *drv_paths])
        if path.endswith(".drv")
    }


def _changed_derivations(drv_paths: list[str], baseline: set[str]) -> set[str]:
    return _closure_derivations(drv_paths) - baseline


def _derivation_outputs(derivations: set[str]) -> set[str]:
    """Warm fixed-output fetches and return only rebuildable output paths."""
    shown = json.loads(subprocess.check_output(
        ["nix", "derivation", "show", *sorted(derivations)], text=True
    ))
    outputs = set()
    fetches = []
    for drv, data in shown.get("derivations", shown).items():
        for output in data["outputs"].values():
            if output.get("hashAlgo") or output.get("hash"):
                fetches.append(f"{Path('/nix/store') / drv}^*")
            else:
                outputs.add(str(Path("/nix/store") / output["path"]))
    if fetches:
        subprocess.run(["nix", "build", "--no-link", *fetches], check=True)
    return outputs


def derivation_path(repo: Path, fixture: dict, builder: str, variant: str) -> Path:
    return repo / "benchmarks/.work" / f"drvs-{fixture['id']}-{builder}-{variant}.txt"


def record_baseline_closure(repo: Path, fixture: dict, builder: str, args: argparse.Namespace) -> None:
    """Record the baseline derivation closure so changed derivations can be evicted."""
    for variant in ("build", "check"):
        derivations = _closure_derivations(
            target_derivations(repo, fixture, builder, variant, args)
        )
        derivation_path(repo, fixture, builder, variant).write_text(
            "\n".join(sorted(derivations)) + "\n"
        )


class StoreBusy(RuntimeError):
    """A live store reference prevents an uncontaminated measurement."""


def delete_outputs(paths: set[str]) -> None:
    for attempt in range(2):
        # A refused deletion may already have removed some of the outputs.
        remaining = sorted(path for path in paths if os.path.lexists(path))
        if not remaining:
            return
        result = subprocess.run(["nix", "store", "delete", *remaining], stderr=subprocess.PIPE, text=True)
        if result.returncode == 0:
            return
        if not re.search(r"still (?:alive|in use)|(?:GC|temp(?:orary)?) root|is a root", result.stderr, re.I):
            result.check_returncode()
        if attempt:
            raise StoreBusy("Nix store output still in use after retry")
        time.sleep(2)


def _delete_evicted(repo: Path, fixture: dict, scenario: dict, paths: set[str]) -> None:
    """Clear changed outputs and their benchmark referrers from prior samples."""
    realized = {path for path in paths if os.path.lexists(path)}
    if not realized:
        return
    # Builders and variants can share vendor trees. Include only referrers
    # recorded for this fixture and mutation, leaving unrelated paths alone.
    expectations = json.loads(derivations_file(repo).read_text())[fixture["id"]]
    names = {
        name
        for builder, cases in expectations.items()
        if builder != "bloomery-quick"
        for variant in cases.get(scenario["id"], {}).values()
        for name in variant
    }
    referrers = _nix_lines(["nix-store", "-q", "--referrers-closure", *realized])
    realized.update(path for path in referrers if derivation_name(path) in names)
    delete_outputs(realized)


def evict_changed_outputs(
    repo: Path, fixture: dict, builder: str, scenario: dict, variant: str, args: argparse.Namespace
) -> None:
    """Delete the outputs of derivations absent from the baseline closure."""
    drvs_file = derivation_path(repo, fixture, builder, variant)
    baseline_drvs = set(drvs_file.read_text().split())
    targets = target_derivations(repo, fixture, builder, variant, args)
    changed = _changed_derivations(targets, baseline_drvs)
    if not changed:
        raise RuntimeError("dependency mutation changed no derivations")
    _delete_evicted(repo, fixture, scenario, _derivation_outputs(changed))


DEPENDENCY_MUTATIONS = {"registry-version", "member-add"}


def apply_mutation(repo: Path, fixture: dict, scenario: dict) -> None:
    """Apply the scenario mutation without regenerating derived inputs."""
    space = fixture_path(repo, fixture)
    mutation = scenario["mutation"]
    target = scenario.get("target")
    if mutation == "none":
        return
    if mutation == "source-nonce":
        path = space / target
        path.write_text(path.read_text() + f"\n// benchmark-nonce: {uuid.uuid4()}\n")
        return
    raise SystemExit(f"unknown mutation '{mutation}'")


def prepare_scenario(
    repo: Path, fixture: dict, builder: str, scenario: dict, variant: str, args: argparse.Namespace
) -> None:
    """Restore baseline, apply the mutation, regenerate derived inputs, and evict."""
    label = f"{fixture['id']}.{builder}.{scenario['id']}.{variant}"
    prep_log = result_log_dir(repo) / f"{label}.prep.log"
    prep_log.parent.mkdir(parents=True, exist_ok=True)
    prep_log.write_text(f"# {label} preparation\n")
    reset_workspace(repo, fixture)
    if scenario["mutation"] in DEPENDENCY_MUTATIONS:
        regenerate_derived(repo, fixture, scenario, prep_log)
        if builder == "crate2nix":
            regenerate_codegen(repo, fixture, prep_log)
        evict_changed_outputs(repo, fixture, builder, scenario, variant, args)
    else:
        apply_mutation(repo, fixture, scenario)


def nix_common(repo: Path, fixture: dict, builder: str, system: str, rev: str, args: argparse.Namespace) -> list[str]:
    return [
        "--override-input",
        "nixpkgs",
        nixpkgs_input(rev),
        "--override-input",
        "workspace",
        f"path:{fixture_path(repo, fixture)}",
        "--no-write-lock-file",
        "--max-jobs",
        str(args.max_jobs),
        "--cores",
        str(args.cores),
    ]


def flake_ref(repo: Path, builder: str) -> str:
    return f"git+file://{repo}?dir=benchmarks/flakes/{builder}"


def run_builder(
    repo: Path, fixture: dict, builder: str, scenario: dict, variant: str, args: argparse.Namespace
) -> None:
    rev = nixpkgs_revision(repo)
    flake = flake_ref(repo, builder)
    common = nix_common(repo, fixture, builder, args.system, rev, args)
    common.extend(nix_no_substituters())
    if variant == "build":
        command = ["nix", "build", f"{flake}#packages.{args.system}.default", "--no-link", *common]
    elif variant == "check":
        command = ["nix", "flake", "check", flake, *common]
    else:
        raise SystemExit(f"unknown variant '{variant}'")
    label = f"{fixture['id']}.{builder}.{scenario['id']}.{variant}"
    log_path = result_log_dir(repo) / f"{label}.log"
    output = run_logged(log_path, command, repo, check=True, append=False)
    leaked = [
        line.strip()
        for line in output.splitlines()
        if "copying path" in line or "substituting" in line.lower()
    ]
    if leaked:
        raise RuntimeError(f"{label}: substituter use detected:\n" + "\n".join(leaked))
    built = built_derivations(output)
    (log_path.parent / f"{label}.built").write_text("".join(f"{drv}\n" for drv in built))
    built_names = normalized_derivations(built)
    if getattr(args, "record_derivations", False):
        record_derivations(repo, fixture["id"], builder, scenario["id"], variant, built_names)
    else:
        expected = expected_derivations(
            repo, fixture["id"], builder, scenario["id"], variant
        )
        if expected is None:
            raise RuntimeError(f"{label}: no expected derivations recorded")
        if built_names != expected:
            raise RuntimeError(
                f"{label}: built derivations differ from expectations\n"
                f"expected: {expected}\nactual:   {built_names}"
            )
    announce(f"{label}: built {len(built_names)} derivation(s): {', '.join(built_names)}")


def verify_app(package: Path, fixture: dict, builder: str) -> None:
    """Reject missing or inequivalent binaries before measuring anything."""
    actual = subprocess.check_output([package / "bin/app"], text=True, timeout=15)
    expected = fixture["stdout"] + "\n"
    if actual != expected:
        raise RuntimeError(f"{fixture['id']}.{builder}: expected {expected!r}, got {actual!r}")


def seed_builder_cache(repo: Path, fixture: dict, builder: str, args: argparse.Namespace) -> None:
    """Build the baseline default package and checks once to warm the store."""
    reset_workspace(repo, fixture)
    rev = nixpkgs_revision(repo)
    flake = flake_ref(repo, builder)
    common = nix_common(repo, fixture, builder, args.system, rev, args)
    package = subprocess.check_output(
        ["nix", "build", f"{flake}#packages.{args.system}.default",
         "--no-link", "--print-out-paths", *common],
        cwd=repo, text=True,
    ).strip()
    verify_app(Path(package), fixture, builder)
    subprocess.run(["nix", "flake", "check", flake, *common], cwd=repo, check=True)


def cmd_run(args: argparse.Namespace) -> int:
    repo = find_repo()
    catalog = load_catalog(repo)
    fixtures = select_fixtures(catalog, args.fixture)
    builders = select_builders(repo, args.builder)
    scenarios = select_scenarios(catalog, args.scenario)
    for fixture in fixtures:
        restore_baseline(repo, fixture, refresh=args.refresh_baseline)

    results_dir = repo / "benchmarks/results"
    raw_dir = results_dir / "raw"
    raw_dir.mkdir(parents=True, exist_ok=True)
    environment = {
        **series_metadata(),
        "concurrent_load_1m": {},
        "skipped": {},
        "runs": args.runs,
        "warmup": args.warmup,
        "system": args.system,
        "nixpkgs_revision": nixpkgs_revision(repo),
        "rust_version": rust_version(),
        "max_jobs": args.max_jobs,
        "cores": args.cores,
        "fixtures": {
            fixture["id"]: fixture.get("description", "") for fixture in fixtures
        },
        "scenarios": {
            scenario["id"]: scenario.get("description", "") for scenario in scenarios
        },
    }
    meta = report.build_meta(environment=environment, builders=run_revisions(repo, builders))
    meta_path = results_dir / "meta.json"
    meta_path.write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n")

    # Relative commands keep checkout paths out of published Hyperfine JSON.
    harness = Path("benchmarks/harness")
    exports = []
    failures = []
    for fixture in fixtures:
        for builder in builders:
            seed_builder_cache(repo, fixture, builder, args)
            if any(s["mutation"] in DEPENDENCY_MUTATIONS for s in scenarios):
                record_baseline_closure(repo, fixture, builder, args)
            for scenario in scenarios:
                for variant in scenario["variants"]:
                    export = raw_dir / f"{fixture['id']}.{builder}.{scenario['id']}.{variant}.json"
                    export.unlink(missing_ok=True)
                    prepare = (
                        f"{harness}/prepare.sh {fixture['id']} {builder} {scenario['id']} {variant}"
                        f" --system {args.system} --max-jobs {args.max_jobs} --cores {args.cores}"
                    )
                    measure = (
                        f"{harness}/measure.sh {fixture['id']} {builder} {scenario['id']} {variant}"
                        f" --system {args.system} --max-jobs {args.max_jobs} --cores {args.cores}"
                    )
                    if args.record_derivations:
                        measure += " --record-derivations"
                    label = export.stem
                    logs = result_log_dir(repo)
                    logs.mkdir(parents=True, exist_ok=True)
                    skip = logs / f"{label}.skip"
                    error = logs / f"{label}.error"
                    skip.unlink(missing_ok=True)
                    error.unlink(missing_ok=True)
                    load = environment["concurrent_load_1m"][label] = {"start": os.getloadavg()[0]}
                    try:
                        subprocess.run(
                            [
                                "hyperfine",
                                *([] if os.getenv("CI") else ["--show-output"]),
                                "--prepare",
                                prepare,
                                "--warmup",
                                str(args.warmup),
                                "--runs",
                                str(args.runs),
                                "--shell",
                                "none",
                                "--export-json",
                                str(export),
                                measure,
                            ],
                            cwd=repo,
                            check=True,
                        )
                        exports.append(str(export))
                    except subprocess.CalledProcessError:
                        export.unlink(missing_ok=True)
                        if skip.exists():
                            environment["skipped"][label] = skip.read_text()
                            print(f"skipped {label}: {skip.read_text()}", file=sys.stderr)
                            continue
                        if error.exists():
                            print(error.read_text(), file=sys.stderr)
                        failures.append(label)
                        print(f"benchmark failed: {label}", file=sys.stderr)
                    finally:
                        load["end"] = os.getloadavg()[0]
    meta_path.write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n")
    for fixture in fixtures:
        reset_workspace(repo, fixture)
    if failures:
        print("failed benchmarks: " + ", ".join(failures), file=sys.stderr)
        return 1
    report.main(
        [
            "--explicit-results",
            "--results-dir",
            str(results_dir),
            "--meta",
            str(meta_path),
            *exports,
        ]
    )
    return 0


def _lookup(repo: Path, fixture_id: str, scenario_id: str) -> tuple[dict, dict]:
    catalog = load_catalog(repo)
    fixture = next(item for item in catalog["fixtures"] if item["id"] == fixture_id)
    scenario = next(item for item in catalog["scenarios"] if item["id"] == scenario_id)
    return fixture, scenario


def cmd_prepare(args: argparse.Namespace) -> int:
    repo = find_repo()
    fixture, scenario = _lookup(repo, args.fixture, args.scenario)
    prepare_scenario(repo, fixture, args.builder, scenario, args.variant, args)
    return 0


def cmd_measure(args: argparse.Namespace) -> int:
    repo = find_repo()
    fixture, scenario = _lookup(repo, args.fixture, args.scenario)
    run_builder(repo, fixture, args.builder, scenario, args.variant, args)
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    run = subparsers.add_parser("run", help="run the benchmark suite")
    run.add_argument("--fixture", action="append", default=[])
    run.add_argument("--builder", action="append", default=[])
    run.add_argument("--scenario", action="append", default=[])
    run.add_argument("--runs", type=int, default=10)
    run.add_argument("--warmup", type=int, default=1)
    run.add_argument("--system", default="x86_64-linux")
    run.add_argument("--max-jobs", type=int, default=4)
    run.add_argument("--cores", type=int, default=os.cpu_count() or 1)
    run.add_argument(
        "--refresh-baseline",
        action="store_true",
        help="re-snapshot each fixture before running instead of restoring the existing snapshot",
    )
    run.add_argument(
        "--record-derivations",
        action="store_true",
        help="record the derivations each benchmark builds into benchmarks/harness/derivations.json",
    )
    run.set_defaults(func=cmd_run)

    prepare = subparsers.add_parser("prepare", help="reset a fixture and apply a scenario")
    prepare.add_argument("fixture")
    prepare.add_argument("builder")
    prepare.add_argument("scenario")
    prepare.add_argument("variant", nargs="?", default="build")
    prepare.add_argument("--system", default="x86_64-linux")
    prepare.add_argument("--max-jobs", type=int, default=4)
    prepare.add_argument("--cores", type=int, default=os.cpu_count() or 1)
    prepare.set_defaults(func=cmd_prepare)

    measure = subparsers.add_parser("measure", help="time a builder for a prepared scenario")
    measure.add_argument("fixture")
    measure.add_argument("builder")
    measure.add_argument("scenario")
    measure.add_argument("variant", nargs="?", default="build")
    measure.add_argument("--system", default="x86_64-linux")
    measure.add_argument("--max-jobs", type=int, default=4)
    measure.add_argument("--cores", type=int, default=os.cpu_count() or 1)
    measure.add_argument("--record-derivations", action="store_true")
    measure.set_defaults(func=cmd_measure)

    args = parser.parse_args(argv)
    if args.command == "run":
        return args.func(args)
    # Hyperfine hides child diagnostics in CI. Keep skips distinct from failures.
    label = f"{args.fixture}.{args.builder}.{args.scenario}.{args.variant}"
    logs = result_log_dir(find_repo())
    try:
        return args.func(args)
    except StoreBusy as exc:
        (logs / f"{label}.skip").write_text(str(exc))
        return 1
    except Exception as exc:
        stderr = exc.stderr if isinstance(exc, subprocess.CalledProcessError) else ""
        (logs / f"{label}.error").write_text((stderr or "") + traceback.format_exc())
        raise


if __name__ == "__main__":
    raise SystemExit(main())