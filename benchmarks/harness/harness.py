#!/usr/bin/env python3
"""Drive the Bloomery benchmark subflakes with hyperfine.

The harness snapshots each fixture workspace. Preparation (untimed) restores the
baseline, applies the comparison mode and one scenario mutation, regenerates the
derived locks and generated Nix, and evicts changed outputs. The timed command
only runs the builder. Reporting is delegated to ``report.py``.
"""

from __future__ import annotations

import argparse
import filecmp
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
import uuid
from pathlib import Path

import report

CODEGEN_BUILDERS = {
    # builder: (generator arguments, generated file name)
    # `--locked` stops cargo2nix from re-resolving Cargo.lock.
    "cargo2nix": (["--locked"], "cargo2nix.Cargo.gen"),
    "crate2nix": (["generate"], "crate2nix.Cargo.gen"),
}
DEPENDENCY_MUTATIONS = {"registry-version", "registry-lock", "member-add"}
MODE_CONFIG = "bloomery-config.toml"


def find_repo() -> Path:
    repo = Path.cwd()
    if not (repo / "flake.nix").is_file() or not (repo / "benchmarks").is_dir():
        raise SystemExit("run the benchmark from the repository root")
    return repo


def load_catalog(repo: Path) -> dict:
    return json.loads((repo / "benchmarks/harness/scenarios.json").read_text())


def fixture_path(repo: Path, fixture: dict) -> Path:
    return repo / fixture["path"]


def mode_path(repo: Path, mode: dict) -> Path:
    return repo / mode["path"]


def baseline(repo: Path, fixture: dict) -> Path:
    return repo / "benchmarks/.work" / f"baseline-{fixture['id']}"


def label(mode: dict, fixture: dict, builder: str, scenario: dict, variant: str) -> str:
    return f"{mode['id']}.{fixture['id']}.{builder}.{scenario['id']}.{variant}"


def _select(entries: list[dict], requested: list[str], kind: str) -> list[dict]:
    if not requested:
        return entries
    known = {entry["id"] for entry in entries}
    unknown = [name for name in requested if name not in known]
    if unknown:
        raise SystemExit(f"unknown {kind}(s): {', '.join(unknown)}")
    return [entry for entry in entries if entry["id"] in requested]


def select_modes(catalog: dict, requested: list[str]) -> list[dict]:
    return _select(catalog["modes"], requested, "mode")


def select_fixtures(catalog: dict, requested: list[str]) -> list[dict]:
    return _select(catalog["fixtures"], requested, "fixture")


def select_scenarios(catalog: dict, requested: list[str]) -> list[dict]:
    return _select(catalog["scenarios"], requested, "scenario")


def applies_to(scenario: dict, fixture: dict) -> bool:
    """Whether the scenario measures the fixture; scenarios without ``fixtures`` measure every group."""
    return fixture["id"] in scenario.get("fixtures", [fixture["id"]])


def select_builders(repo: Path, requested: list[str]) -> list[str]:
    available = sorted(
        path.name for path in (repo / "benchmarks/flakes").iterdir() if path.is_dir()
    )
    if not requested:
        return available
    unknown = [name for name in requested if name not in available]
    if unknown:
        raise SystemExit(f"unknown builder(s): {', '.join(unknown)}")
    return requested


def nixpkgs_revision(repo: Path) -> str:
    metadata = subprocess.run(
        ["nix", "flake", "metadata", "--json", str(repo)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    locks = json.loads(metadata)["locks"]["nodes"]
    return locks["nixpkgs"]["locked"]["rev"]


def nixpkgs_input(rev: str) -> str:
    return f"github:NixOS/nixpkgs/{rev}"


def rust_version(rev: str) -> str:
    """The rustc version of the nixpkgs revision every builder evaluates."""
    try:
        version = subprocess.run(
            ["nix", "eval", "--raw", f"{nixpkgs_input(rev)}#rustc.version"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"
    return f"rustc {version}"


def snapshot_baseline(repo: Path, fixture: dict) -> None:
    target = baseline(repo, fixture)
    shutil.rmtree(target, ignore_errors=True)
    shutil.copytree(
        fixture_path(repo, fixture),
        target,
        symlinks=True,
        ignore=shutil.ignore_patterns("target", ".work"),
    )


def reset_workspace(repo: Path, fixture: dict) -> None:
    target = fixture_path(repo, fixture)
    if target.exists():
        shutil.rmtree(target)
    shutil.copytree(baseline(repo, fixture), target, symlinks=True)


def mutation_marker(repo: Path, fixture: dict) -> Path:
    """Exists while the harness has modified the fixture and not yet restored it."""
    return repo / "benchmarks/.work" / f"mutated-{fixture['id']}"


def mark_mutated(repo: Path, fixture: dict) -> None:
    marker = mutation_marker(repo, fixture)
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.touch()


def finish_fixture(repo: Path, fixture: dict) -> None:
    """Restore the fixture from its snapshot and clear the mutation marker."""
    reset_workspace(repo, fixture)
    mutation_marker(repo, fixture).unlink(missing_ok=True)


def restore_baseline(repo: Path, fixture: dict, refresh: bool = False) -> None:
    """Restore the fixture from its baseline snapshot at the start of a run.

    The snapshot is created when it is missing or ``refresh`` is set. With the
    mutation marker present the fixture holds an interrupted run's leftovers,
    which are discarded. Without it, a fixture that differs from its snapshot
    was edited by hand, and the run stops so the edit is neither lost nor
    silently adopted.
    """
    interrupted = mutation_marker(repo, fixture).exists()
    if refresh or not baseline(repo, fixture).is_dir():
        if interrupted:
            if baseline(repo, fixture).is_dir():
                hint = "run once without --refresh-baseline to restore it"
            else:
                hint = (
                    "its snapshot is missing, so restore the fixture by hand and delete "
                    f"{mutation_marker(repo, fixture)}"
                )
            raise SystemExit(f"{fixture['id']} holds an interrupted run's changes; {hint}")
        snapshot_baseline(repo, fixture)
    elif not interrupted:
        edited = snapshot_differences(repo, fixture)
        if edited:
            raise SystemExit(
                f"{fixture['id']} differs from its baseline snapshot in {', '.join(edited)}; "
                "pass --refresh-baseline to adopt the edits"
            )
    mark_mutated(repo, fixture)
    finish_fixture(repo, fixture)


def snapshot_differences(repo: Path, fixture: dict) -> list[str]:
    """Relative paths whose content differs between the fixture and its snapshot."""

    def files(root: Path) -> set[str]:
        return {
            str(path.relative_to(root))
            for path in root.rglob("*")
            if path.is_file() and not {"target", ".work"} & set(path.relative_to(root).parts)
        }

    space, snapshot = fixture_path(repo, fixture), baseline(repo, fixture)
    current, recorded = files(space), files(snapshot)
    changed = {
        name
        for name in current & recorded
        if not filecmp.cmp(space / name, snapshot / name, shallow=False)
    }
    return sorted((current ^ recorded) | changed)


def apply_mode(repo: Path, fixture: dict, mode: dict) -> None:
    """Replace the fixture's Bloomery config with the mode's complete config."""
    source = mode_path(repo, mode) / MODE_CONFIG
    if not source.is_file():
        raise SystemExit(f"mode {mode['id']} has no {MODE_CONFIG}")
    shutil.copyfile(source, fixture_path(repo, fixture) / ".bloomery/config.toml")


def restore_for_mode(repo: Path, fixture: dict, mode: dict) -> None:
    # Marked before the reset, so a kill mid-copy is still recognised as a leftover.
    mark_mutated(repo, fixture)
    reset_workspace(repo, fixture)
    apply_mode(repo, fixture, mode)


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


def lock_packages(lock_path: Path) -> set[tuple[str, str, str | None]]:
    """The (name, version, source) entries of a Cargo.lock."""
    lock = tomllib.loads(lock_path.read_text())
    return {
        (package["name"], package["version"], package.get("source"))
        for package in lock.get("package", [])
    }


def unexpected_lock_changes(
    before: set[tuple[str, str, str | None]],
    after: set[tuple[str, str, str | None]],
    allowed: dict,
) -> list[str]:
    """Describe lock entries that changed outside the scenario's ``lock_changes``."""
    packages = allowed.get("packages", {})
    members = allowed.get("members", False)
    before_names = {name for name, _version, _source in before}

    def entries(lock: set[tuple[str, str, str | None]], name: str) -> int:
        return sum(1 for entry in lock if entry[0] == name)

    problems = []
    for name, version, source in sorted(after - before, key=str):
        # A declared package may move to its declared version only, in place.
        if packages.get(name) == version and entries(before, name) == entries(after, name):
            continue
        # A declared member addition may add new path packages, never re-version one.
        if members and source is None and name not in before_names:
            continue
        problems.append(f"added {name} {version}")
    for name, version, _source in sorted(before - after, key=str):
        replaced = name in packages and entries(before, name) == entries(after, name)
        if not replaced:
            problems.append(f"removed {name} {version}")
    return problems


def verify_lock_changes(repo: Path, fixture: dict, scenario: dict) -> None:
    problems = unexpected_lock_changes(
        lock_packages(baseline(repo, fixture) / "Cargo.lock"),
        lock_packages(fixture_path(repo, fixture) / "Cargo.lock"),
        scenario.get("lock_changes", {}),
    )
    if problems:
        raise SystemExit(
            f"{scenario['id']}: Cargo.lock changed outside lock_changes: "
            + "; ".join(problems)
        )


def regenerate_derived(repo: Path, fixture: dict, log_path: Path) -> None:
    """Re-resolve Cargo.lock minimally and regenerate bloomery.lock."""
    space = fixture_path(repo, fixture)
    cargo = shutil.which("cargo")
    if cargo is None:
        raise SystemExit("cargo is required to regenerate Cargo.lock")
    # `--workspace` keeps every locked version that still satisfies the
    # manifests, so only the mutated requirement is re-resolved.
    run_logged(log_path, [cargo, "update", "--workspace"], space, check=True)
    bloomery = os.environ.get("BLOOMERY_BIN") or shutil.which("bloomery")
    if bloomery is None:
        raise SystemExit("bloomery is required to regenerate bloomery.lock; set BLOOMERY_BIN")
    run_logged(log_path, [bloomery, "sync"], space, check=True)


def regenerate_codegen(
    repo: Path,
    fixture: dict,
    mode: dict,
    builder: str,
    log_path: Path,
    args: argparse.Namespace,
    *,
    substitute: bool = False,
) -> None:
    """Regenerate the builder's expression with its pinned generator."""
    arguments, generated = CODEGEN_BUILDERS[builder]
    space = fixture_path(repo, fixture)
    cargo_nix = space / "Cargo.nix"
    cargo_nix.unlink(missing_ok=True)
    command = [
        "nix",
        "run",
        f"{flake_ref(repo, builder)}#apps.{args.system}.generate",
        *nix_inputs(repo, fixture, mode, args.nixpkgs_rev, substitute=substitute),
        "--",
        *arguments,
    ]
    run_logged(log_path, command, space, check=True)
    if not cargo_nix.exists():
        raise SystemExit(f"{builder} generator did not write Cargo.nix")
    cargo_nix.rename(space / generated)


def nix_inputs(
    repo: Path, fixture: dict, mode: dict, rev: str, *, substitute: bool = False
) -> list[str]:
    """Input overrides shared by every evaluation, seed, and timed command.

    Only seeding passes ``substitute``, so the untimed warm-up may fetch from
    binary caches while preparation and timed runs build locally.
    """
    return [
        "--override-input",
        "nixpkgs",
        nixpkgs_input(rev),
        "--override-input",
        "workspace",
        f"path:{fixture_path(repo, fixture)}",
        "--override-input",
        "mode",
        f"path:{mode_path(repo, mode)}",
        "--no-write-lock-file",
        *([] if substitute else nix_no_substituters()),
    ]


def nix_parallelism(args: argparse.Namespace) -> list[str]:
    return ["--max-jobs", str(args.max_jobs), "--cores", str(args.cores)]


def nix_no_substituters() -> list[str]:
    """Disable substituters so timed builds must build evicted outputs locally."""
    return ["--option", "substituters", ""]


def flake_ref(repo: Path, builder: str) -> str:
    return f"git+file://{repo}?dir=benchmarks/flakes/{builder}"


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
    """Reduce a derivation path to its stable name, normalising random members."""
    name = derivation.rsplit("/", 1)[-1]
    if name.endswith(".drv"):
        name = name[: -len(".drv")]
    name = re.sub(r"^[0-9a-z]{32}-", "", name)
    return re.sub(r"extra_[0-9a-f]{8}", "extra_<nonce>", name)


def normalized_derivations(derivations: list[str]) -> list[str]:
    return sorted({derivation_name(derivation) for derivation in derivations})


def derivations_file(repo: Path) -> Path:
    return repo / "benchmarks/harness/derivations.json"


def _expectation_keys(
    mode: dict, fixture: dict, builder: str, scenario: dict
) -> list[str]:
    return [mode["id"], fixture["id"], builder, scenario["id"]]


def expected_derivations(
    repo: Path, mode: dict, fixture: dict, builder: str, scenario: dict, variant: str
) -> list[str] | None:
    path = derivations_file(repo)
    if not path.exists():
        return None
    node = json.loads(path.read_text())
    for key in _expectation_keys(mode, fixture, builder, scenario):
        node = node.get(key, {})
    return node.get(variant)


def record_derivations(
    repo: Path,
    mode: dict,
    fixture: dict,
    builder: str,
    scenario: dict,
    variant: str,
    names: list[str],
) -> None:
    path = derivations_file(repo)
    data = json.loads(path.read_text()) if path.exists() else {}
    node = data
    for key in _expectation_keys(mode, fixture, builder, scenario):
        node = node.setdefault(key, {})
    node[variant] = names
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def _nix_lines(command: list[str]) -> list[str]:
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    return result.stdout.split()


def _eval_raw(repo: Path, flake: str, attr: str, inputs: list[str]) -> str:
    return subprocess.run(
        ["nix", "eval", "--raw", f"{flake}#{attr}", *inputs],
        cwd=repo,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def target_derivations(
    repo: Path, mode: dict, fixture: dict, builder: str, variant: str, args: argparse.Namespace
) -> list[str]:
    """Return the derivation paths the variant would build."""
    flake = flake_ref(repo, builder)
    inputs = nix_inputs(repo, fixture, mode, args.nixpkgs_rev)
    if variant == "build":
        return [_eval_raw(repo, flake, f"packages.{args.system}.default.drvPath", inputs)]
    drv_paths = json.loads(
        subprocess.run(
            [
                "nix",
                "eval",
                "--json",
                f"{flake}#checks.{args.system}",
                *inputs,
                "--apply",
                "checks: builtins.mapAttrs (_: check: check.drvPath) checks",
            ],
            cwd=repo,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    )
    return [drv_paths[name] for name in sorted(drv_paths)]


def _closure_derivations(drv_paths: list[str]) -> set[str]:
    """All derivations in the closure of the given derivations."""
    if not drv_paths:
        return set()
    output = subprocess.run(
        ["nix-store", "-qR", *drv_paths], capture_output=True, text=True, check=True
    ).stdout
    return {path for path in output.split() if path.endswith(".drv")}


def _changed_derivations(drv_paths: list[str], baseline_drvs: set[str]) -> set[str]:
    """Derivations reachable from drv_paths that are absent from the baseline closure.

    A baseline closure is closed under references, so the set difference is
    exactly the part of the graph a mutation changed.
    """
    return _closure_derivations(drv_paths) - baseline_drvs


def _show_derivations(derivations: set[str]) -> dict[str, dict]:
    """``nix derivation show`` records keyed by derivation basename."""
    shown: dict = {}
    ordered = sorted(derivations)
    for index in range(0, len(ordered), 200):
        result = subprocess.run(
            ["nix", "derivation", "show", *ordered[index : index + 200]],
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode == 0 and result.stdout.strip():
            records = json.loads(result.stdout).get("derivations", {})
            shown.update({name.rsplit("/", 1)[-1]: data for name, data in records.items()})
    return shown


def _is_fixed_output(output: dict) -> bool:
    return bool(output.get("hashAlgo") or output.get("hash"))


def _derivation_outputs(derivations: set[str]) -> set[str]:
    """Output paths produced by the given derivations, skipping fixed-output fetches."""
    outputs: set[str] = set()
    for data in _show_derivations(derivations).values():
        for output in data.get("outputs", {}).values():
            if _is_fixed_output(output):
                continue
            path = output.get("path")
            if path:
                outputs.add(path if path.startswith("/nix/store/") else f"/nix/store/{path}")
    return outputs


def _fixed_output_derivations(derivations: list[str]) -> set[str]:
    """The fixed-output fetches among the derivations.

    Eviction never deletes a fetch, so whether one builds depends on earlier
    store state rather than on the scenario.
    """
    shown = _show_derivations(set(derivations))
    return {
        derivation
        for derivation in derivations
        if any(
            _is_fixed_output(output)
            for output in shown.get(derivation.rsplit("/", 1)[-1], {}).get("outputs", {}).values()
        )
    }


def store_state_dir(repo: Path) -> Path:
    """Baseline closures, protected outputs, and GC roots of the current run's seeds."""
    return repo / "benchmarks/.work/store"


def derivation_path(repo: Path, mode: dict, fixture: dict, builder: str, variant: str) -> Path:
    return store_state_dir(repo) / f"drvs-{mode['id']}-{fixture['id']}-{builder}-{variant}.txt"


def protected_path(repo: Path, mode: dict, fixture: dict, builder: str) -> Path:
    return store_state_dir(repo) / f"outputs-{mode['id']}-{fixture['id']}-{builder}.txt"


def gc_root_dir(repo: Path, mode: dict, fixture: dict, builder: str) -> Path:
    return store_state_dir(repo) / "gcroots" / f"{mode['id']}-{fixture['id']}-{builder}"


def reset_store_state(repo: Path) -> None:
    """Forget earlier seeds and release their GC roots."""
    shutil.rmtree(store_state_dir(repo), ignore_errors=True)


def _valid_outputs(derivations: set[str]) -> set[str]:
    """Every valid output of the derivations, fixed-output sources included."""
    outputs: set[str] = set()
    ordered = sorted(derivations)
    for index in range(0, len(ordered), 500):
        batch = ordered[index : index + 500]
        outputs.update(
            subprocess.run(
                ["nix-store", "-q", "--outputs", *batch], capture_output=True, text=True, check=True
            ).stdout.split()
        )
    invalid: set[str] = set()
    ordered = sorted(outputs)
    for index in range(0, len(ordered), 500):
        invalid.update(
            subprocess.run(
                ["nix-store", "--check-validity", "--print-invalid", *ordered[index : index + 500]],
                capture_output=True,
                text=True,
                check=True,
            ).stdout.split()
        )
    return outputs - invalid


def root_outputs(link_dir: Path, outputs: set[str]) -> None:
    """Register indirect GC roots for the outputs, so no garbage collection removes them."""
    shutil.rmtree(link_dir, ignore_errors=True)
    link_dir.mkdir(parents=True)
    ordered = sorted(outputs)
    for index in range(0, len(ordered), 500):
        subprocess.run(
            [
                "nix",
                "build",
                *ordered[index : index + 500],
                "--out-link",
                str(link_dir / f"batch-{index // 500}"),
                *nix_no_substituters(),
            ],
            capture_output=True,
            text=True,
            check=True,
        )


def record_baseline_closure(
    repo: Path, mode: dict, fixture: dict, builder: str, variants: list[str], args: argparse.Namespace
) -> None:
    """Record and GC-root the seeded baseline, so eviction and collection both spare it."""
    store_state_dir(repo).mkdir(parents=True, exist_ok=True)
    closure: set[str] = set()
    for variant in variants:
        derivations = _closure_derivations(
            target_derivations(repo, mode, fixture, builder, variant, args)
        )
        derivation_path(repo, mode, fixture, builder, variant).write_text(
            "\n".join(sorted(derivations)) + "\n"
        )
        closure |= derivations
    outputs = _valid_outputs(closure)
    protected_path(repo, mode, fixture, builder).write_text("\n".join(sorted(outputs)) + "\n")
    root_outputs(gc_root_dir(repo, mode, fixture, builder), outputs)


def _seeded(repo: Path, pattern: str) -> set[str]:
    """The union of one kind of record across every baseline seeded in this run."""
    return {
        line
        for path in store_state_dir(repo).glob(pattern)
        for line in path.read_text().split()
    }


def _delete_evicted(paths: set[str], protected: set[str]) -> None:
    """Delete evicted outputs, first removing unprotected outputs that still reference them.

    Raises when a path stays alive, since a timed build would then reuse it.
    """
    remaining = set(paths)
    attempts = 0
    while remaining and attempts < 64:
        attempts += 1
        progress = False
        for path in sorted(remaining):
            result = subprocess.run(
                ["nix", "store", "delete", path],
                capture_output=True,
                text=True,
                check=False,
            )
            if result.returncode == 0:
                remaining.discard(path)
                progress = True
            else:
                referrers = set(_nix_lines(["nix-store", "-q", "--referrers", path])) - {path}
                discovered = referrers - protected - remaining
                # Newly found referrers are progress: they are deleted on the next pass.
                progress = progress or bool(discovered)
                remaining.update(discovered)
        if not progress:
            break
    if remaining:
        raise SystemExit("eviction left live outputs: " + ", ".join(sorted(remaining)))


def evict_changed_outputs(
    repo: Path, mode: dict, fixture: dict, builder: str, variant: str, args: argparse.Namespace
) -> None:
    """Delete the outputs of derivations absent from every seeded baseline closure."""
    drvs_file = derivation_path(repo, mode, fixture, builder, variant)
    if not drvs_file.exists():
        raise SystemExit(f"missing baseline closure {drvs_file}; seed the builder first")
    targets = target_derivations(repo, mode, fixture, builder, variant, args)
    # A derivation another fixture, mode, or builder seeded is that baseline's, not this change's.
    changed = _changed_derivations(targets, _seeded(repo, "drvs-*.txt"))
    if changed:
        protected = _seeded(repo, "outputs-*.txt")
        _delete_evicted(_derivation_outputs(changed) - protected, protected)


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
    if mutation == "registry-version":
        # The scenario's declared lock change names the package and its new version.
        ((package, version),) = scenario["lock_changes"]["packages"].items()
        manifest = space / "Cargo.toml"
        pattern = rf'{re.escape(package)} = "=[0-9.]+'
        updated = re.sub(pattern, f'{package} = "={version}', manifest.read_text())
        manifest.write_text(updated)
        return
    if mutation == "registry-lock":
        # Re-versions one locked package in place; manifests stay untouched.
        ((package, version),) = scenario["lock_changes"]["packages"].items()
        cargo = shutil.which("cargo")
        if cargo is None:
            raise SystemExit("cargo is required to re-version a locked package")
        subprocess.run(
            [cargo, "update", "--package", package, "--precise", version],
            cwd=space,
            capture_output=True,
            text=True,
            check=True,
        )
        return
    if mutation == "member-add":
        name = f"extra_{uuid.uuid4().hex[:8]}"
        crate = space / "crates" / name
        (crate / "src").mkdir(parents=True, exist_ok=True)
        (crate / "Cargo.toml").write_text(
            "[package]\n"
            f'name = "{name}"\n'
            'version = "0.1.0"\n'
            'edition = "2021"\n'
        )
        (crate / "src/lib.rs").write_text(
            "//! Member added by the benchmark member-add scenario.\n"
            f"pub fn value() -> i64 {{\n    {len(name)}\n}}\n"
        )
        manifest = space / "Cargo.toml"
        manifest.write_text(
            manifest.read_text().replace(
                '"crates/app",',
                f'"crates/app",\n  "crates/{name}",',
            )
        )
        app_manifest = space / "crates/app/Cargo.toml"
        app_manifest.write_text(
            app_manifest.read_text().replace(
                "[dependencies]\n",
                f'[dependencies]\n{name} = {{ path = "../{name}" }}\n',
            )
        )
        app_main = space / "crates/app/src/main.rs"
        app_main.write_text(
            app_main.read_text().replace(
                "fn main() {\n",
                f"fn main() {{\n    let _ = {name}::value();\n",
            )
        )
        return
    raise SystemExit(f"unknown mutation '{mutation}'")


def prepare_scenario(
    repo: Path,
    mode: dict,
    fixture: dict,
    builder: str,
    scenario: dict,
    variant: str,
    args: argparse.Namespace,
) -> None:
    """Restore baseline, apply mode and mutation, regenerate derived inputs, and evict."""
    name = label(mode, fixture, builder, scenario, variant)
    prep_log = result_log_dir(repo) / f"{name}.prep.log"
    prep_log.parent.mkdir(parents=True, exist_ok=True)
    prep_log.write_text(f"# {name} preparation\n")
    restore_for_mode(repo, fixture, mode)
    apply_mutation(repo, fixture, scenario)
    if scenario["mutation"] in DEPENDENCY_MUTATIONS:
        regenerate_derived(repo, fixture, prep_log)
        if builder in CODEGEN_BUILDERS:
            regenerate_codegen(repo, fixture, mode, builder, prep_log, args)
        # Checked after code generation so a generator that re-resolves the lock fails too.
        verify_lock_changes(repo, fixture, scenario)
        evict_changed_outputs(repo, mode, fixture, builder, variant, args)


def builder_command(
    repo: Path,
    mode: dict,
    fixture: dict,
    builder: str,
    variant: str,
    args: argparse.Namespace,
    *,
    substitute: bool = False,
) -> list[str]:
    """The Nix command a variant times; seeding runs it with substitution allowed."""
    flake = flake_ref(repo, builder)
    common = [
        *nix_inputs(repo, fixture, mode, args.nixpkgs_rev, substitute=substitute),
        *nix_parallelism(args),
    ]
    if variant == "build":
        return ["nix", "build", f"{flake}#packages.{args.system}.default", "--no-link", *common]
    if variant == "check":
        return ["nix", "flake", "check", flake, *common]
    raise SystemExit(f"unknown variant '{variant}'")


COVERAGE_KINDS = ("test", "clippy", "doc", "doctest")


def _eval_json(repo: Path, command: list[str]) -> object:
    return json.loads(
        subprocess.run(command, cwd=repo, capture_output=True, text=True, check=True).stdout
    )


def describe_builder(
    repo: Path, mode: dict, fixture: dict, builder: str, args: argparse.Namespace
) -> dict:
    """The builder's ``lib.benchmark`` declaration, checked against its real checks."""
    flake = flake_ref(repo, builder)
    inputs = nix_inputs(repo, fixture, mode, args.nixpkgs_rev)
    declaration = _eval_json(repo, ["nix", "eval", "--json", f"{flake}#lib.benchmark", *inputs])
    check_names = set(
        _eval_json(
            repo,
            ["nix", "eval", "--json", f"{flake}#checks.{args.system}", *inputs, "--apply", "builtins.attrNames"],
        )
    )
    validate_declaration(builder, declaration, check_names)
    return declaration


def validate_declaration(builder: str, declaration: dict, check_names: set[str]) -> None:
    """Fail when a declaration names a coverage kind or check the flake lacks."""
    coverage = declaration.get("coverage", {})
    missing_kinds = [kind for kind in COVERAGE_KINDS if kind not in coverage]
    if missing_kinds:
        raise SystemExit(f"{builder}: lib.benchmark.coverage lacks {', '.join(missing_kinds)}")
    unknown = sorted({name for kind in COVERAGE_KINDS for name in coverage[kind]} - check_names)
    if unknown:
        raise SystemExit(f"{builder}: lib.benchmark names missing checks {', '.join(unknown)}")
    for key in ("granularity", "settings", "gaps"):
        if key not in declaration:
            raise SystemExit(f"{builder}: lib.benchmark lacks {key}")


def run_builder(
    repo: Path,
    mode: dict,
    fixture: dict,
    builder: str,
    scenario: dict,
    variant: str,
    args: argparse.Namespace,
) -> None:
    command = builder_command(repo, mode, fixture, builder, variant, args)
    name = label(mode, fixture, builder, scenario, variant)
    log_path = result_log_dir(repo) / f"{name}.log"
    output = run_logged(log_path, command, repo, check=True, append=False)
    leaked = [
        line.strip()
        for line in output.splitlines()
        if "copying path" in line or "substituting" in line.lower()
    ]
    if leaked:
        raise RuntimeError(f"{name}: substituter use detected:\n" + "\n".join(leaked))
    built = built_derivations(output)
    (log_path.parent / f"{name}.built").write_text("".join(f"{drv}\n" for drv in built))
    fetches = _fixed_output_derivations(built)
    built_names = normalized_derivations([drv for drv in built if drv not in fetches])
    if getattr(args, "record_derivations", False):
        record_derivations(repo, mode, fixture, builder, scenario, variant, built_names)
    else:
        expected = expected_derivations(repo, mode, fixture, builder, scenario, variant)
        if expected is None:
            raise RuntimeError(f"{name}: no expected derivations recorded")
        if built_names != expected:
            raise RuntimeError(
                f"{name}: built derivations differ from expectations\n"
                f"expected: {expected}\nactual:   {built_names}"
            )
    announce(f"{name}: built {len(built_names)} derivation(s): {', '.join(built_names)}")


def seed_builder_cache(
    repo: Path,
    mode: dict,
    fixture: dict,
    builder: str,
    variants: list[str],
    needs_codegen: bool,
    args: argparse.Namespace,
) -> bool:
    """Build the baseline of each measured variant once to warm the store.

    Codegen builders also run their generator when a selected scenario mutates
    dependencies, so preparation never builds it.
    """
    name = label(mode, fixture, builder, {"id": "seed"}, "+".join(variants))
    log_path = result_log_dir(repo) / f"{name}.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    log_path.write_text(f"# {name}\n")
    try:
        restore_for_mode(repo, fixture, mode)
        if builder in CODEGEN_BUILDERS and needs_codegen:
            # Runs the generator only to build it; the committed output is restored
            # so the seeded graph matches the timed one.
            regenerate_codegen(repo, fixture, mode, builder, log_path, args, substitute=True)
            generated = CODEGEN_BUILDERS[builder][1]
            if not filecmp.cmp(
                fixture_path(repo, fixture) / generated, baseline(repo, fixture) / generated, shallow=False
            ):
                raise SystemExit(
                    f"{fixture['id']}/{generated} differs from the pinned {builder} generator output; "
                    "regenerate and commit it"
                )
            restore_for_mode(repo, fixture, mode)
        for variant in variants:
            run_logged(
                log_path,
                builder_command(repo, mode, fixture, builder, variant, args, substitute=True),
                repo,
                check=True,
            )
        record_baseline_closure(repo, mode, fixture, builder, variants, args)
    except (subprocess.CalledProcessError, SystemExit, OSError, ValueError, KeyError) as error:
        print(f"{name}: seed failed: {error}", file=sys.stderr)
        return False
    return True


def _run_args(args: argparse.Namespace) -> str:
    return (
        f" --system {args.system} --max-jobs {args.max_jobs} --cores {args.cores}"
        f" --nixpkgs-rev {args.nixpkgs_rev}"
    )


def builder_revisions(repo: Path, builders: list[str]) -> dict[str, dict[str, str]]:
    """Each builder subflake's pinned ecosystem inputs, keyed by input name."""
    revisions = {}
    for builder in builders:
        lock = json.loads((repo / "benchmarks/flakes" / builder / "flake.lock").read_text())
        nodes = lock["nodes"]
        pinned = {}
        for name, node_name in nodes["root"]["inputs"].items():
            locked = nodes[node_name].get("locked", {}) if isinstance(node_name, str) else {}
            # nixpkgs is overridden with the measured revision; path inputs are local.
            if name != "nixpkgs" and "rev" in locked:
                pinned[name] = locked["rev"]
        revisions[builder] = pinned
    if "bloomery" in revisions:
        # Bloomery is the repository itself, a path input without a locked revision.
        head = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=repo, capture_output=True, text=True, check=False
        ).stdout.strip()
        revisions["bloomery"] = {"repository": head or "unknown"}
    return revisions


def cmd_run(args: argparse.Namespace) -> int:
    repo = find_repo()
    catalog = load_catalog(repo)
    modes = select_modes(catalog, args.mode)
    fixtures = select_fixtures(catalog, args.fixture)
    builders = select_builders(repo, args.builder)
    scenarios = select_scenarios(catalog, args.scenario)
    for fixture in fixtures:
        restore_baseline(repo, fixture, refresh=args.refresh_baseline)
    reset_store_state(repo)

    args.nixpkgs_rev = nixpkgs_revision(repo)
    results_dir = repo / "benchmarks/results"
    raw_dir = results_dir / "raw"
    raw_dir.mkdir(parents=True, exist_ok=True)
    environment = {
        "system": args.system,
        "nixpkgs_revision": args.nixpkgs_rev,
        "rust_version": rust_version(args.nixpkgs_rev),
        "max_jobs": args.max_jobs,
        "cores": args.cores,
        "modes": {mode["id"]: mode.get("description", "") for mode in modes},
        "mode_gaps": {mode["id"]: mode.get("gaps", []) for mode in modes},
        "fixtures": {
            fixture["id"]: fixture.get("description", "") for fixture in fixtures
        },
        "scenarios": {
            scenario["id"]: scenario.get("description", "") for scenario in scenarios
        },
    }
    harness = repo / "benchmarks/harness"
    failures: list[str] = []
    exports: list[Path] = []
    declarations: dict[str, dict[str, dict]] = {}
    try:
        failures, exports, declarations = _run_matrix(
            repo, modes, fixtures, builders, scenarios, raw_dir, harness, args
        )
    finally:
        for fixture in fixtures:
            finish_fixture(repo, fixture)
        # Releases the seeds' GC roots; the store stays warm until the next collection.
        reset_store_state(repo)
    meta = report.build_meta(
        environment=environment,
        builders=builder_revisions(repo, builders),
        declarations=declarations,
    )
    meta_path = results_dir / "meta.json"
    meta_path.write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n")
    # Only this run's exports, so earlier runs' cells never appear under its metadata.
    written = [str(path) for path in exports if path.is_file()]
    if written:
        report.main(["--results-dir", str(results_dir), "--meta", str(meta_path), *written])
    else:
        print("no benchmark exported results; the report is unchanged", file=sys.stderr)
    if failures:
        print("failed benchmarks: " + ", ".join(failures), file=sys.stderr)
        return 1
    return 0


def _run_matrix(
    repo: Path,
    modes: list[dict],
    fixtures: list[dict],
    builders: list[str],
    scenarios: list[dict],
    raw_dir: Path,
    harness: Path,
    args: argparse.Namespace,
) -> tuple[list[str], list[Path], dict[str, dict[str, dict]]]:
    """Seed, prepare, and time every cell.

    Returns the failed labels, the export paths, and each mode's builder
    declarations for the report.
    """
    failures: list[str] = []
    exports: list[Path] = []
    declarations: dict[str, dict[str, dict]] = {}
    for mode in modes:
        for fixture in fixtures:
            measured = [scenario for scenario in scenarios if applies_to(scenario, fixture)]
            if not measured:
                continue
            variants = sorted({variant for scenario in measured for variant in scenario["variants"]})
            needs_codegen = any(scenario["mutation"] in DEPENDENCY_MUTATIONS for scenario in measured)
            for builder in builders:
                described = declarations.setdefault(mode["id"], {})
                # Described after seeding, which leaves the fixture at its baseline in this mode.
                seeded = seed_builder_cache(repo, mode, fixture, builder, variants, needs_codegen, args)
                seeded = seeded and (
                    builder in described or _describe_into(described, repo, mode, fixture, builder, args)
                )
                for scenario in measured:
                    for variant in scenario["variants"]:
                        name = label(mode, fixture, builder, scenario, variant)
                        export = raw_dir / f"{name}.json"
                        export.unlink(missing_ok=True)
                        exports.append(export)
                        if not seeded:
                            failures.append(name)
                            print(f"benchmark failed (seed): {name}", file=sys.stderr)
                            continue
                        positional = name.replace(".", " ")
                        prepare = f"{harness}/prepare.sh {positional}{_run_args(args)}"
                        measure = f"{harness}/measure.sh {positional}{_run_args(args)}"
                        if args.record_derivations:
                            measure += " --record-derivations"
                        try:
                            subprocess.run(
                                [
                                    "hyperfine",
                                    "--prepare",
                                    prepare,
                                    "--warmup",
                                    str(args.warmup),
                                    "--runs",
                                    str(args.runs),
                                    "--style",
                                    "basic",
                                    "--shell",
                                    "none",
                                    "--export-json",
                                    str(export),
                                    measure,
                                ],
                                cwd=repo,
                                check=True,
                            )
                        except subprocess.CalledProcessError:
                            failures.append(name)
                            print(f"benchmark failed: {name}", file=sys.stderr)
    return failures, exports, declarations


def _describe_into(
    described: dict[str, dict], repo: Path, mode: dict, fixture: dict, builder: str, args: argparse.Namespace
) -> bool:
    """Record the builder's declaration; a failure fails the builder like a seed failure."""
    try:
        described[builder] = describe_builder(repo, mode, fixture, builder, args)
    except (subprocess.CalledProcessError, SystemExit, ValueError) as error:
        detail = getattr(error, "stderr", None) or ""
        print(f"{mode['id']}.{fixture['id']}.{builder}: declaration failed: {error}\n{detail}", file=sys.stderr)
        return False
    return True


def _lookup(repo: Path, args: argparse.Namespace) -> tuple[dict, dict, dict]:
    catalog = load_catalog(repo)
    mode = select_modes(catalog, [args.mode])[0]
    fixture = select_fixtures(catalog, [args.fixture])[0]
    scenario = select_scenarios(catalog, [args.scenario])[0]
    if not applies_to(scenario, fixture):
        raise SystemExit(f"scenario {scenario['id']} does not measure fixture {fixture['id']}")
    return mode, fixture, scenario


def cmd_prepare(args: argparse.Namespace) -> int:
    repo = find_repo()
    mode, fixture, scenario = _lookup(repo, args)
    prepare_scenario(repo, mode, fixture, args.builder, scenario, args.variant, args)
    return 0


def cmd_measure(args: argparse.Namespace) -> int:
    repo = find_repo()
    mode, fixture, scenario = _lookup(repo, args)
    run_builder(repo, mode, fixture, args.builder, scenario, args.variant, args)
    return 0


def _add_environment_arguments(parser: argparse.ArgumentParser) -> None:
    cores = os.cpu_count() or 1
    parser.add_argument("--system", default="x86_64-linux")
    parser.add_argument("--max-jobs", type=int, default=cores)
    parser.add_argument("--cores", type=int, default=cores)


def _add_scenario_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("mode")
    parser.add_argument("fixture")
    parser.add_argument("builder")
    parser.add_argument("scenario")
    parser.add_argument("variant", nargs="?", default="build")
    parser.add_argument("--nixpkgs-rev", required=True)
    _add_environment_arguments(parser)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    run = subparsers.add_parser("run", help="run the benchmark suite")
    run.add_argument("--mode", action="append", default=[])
    run.add_argument("--fixture", action="append", default=[])
    run.add_argument("--builder", action="append", default=[])
    run.add_argument("--scenario", action="append", default=[])
    run.add_argument("--runs", type=int, default=10)
    run.add_argument("--warmup", type=int, default=1)
    _add_environment_arguments(run)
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
    _add_scenario_arguments(prepare)
    prepare.set_defaults(func=cmd_prepare)

    measure = subparsers.add_parser("measure", help="time a builder for a prepared scenario")
    _add_scenario_arguments(measure)
    measure.add_argument("--record-derivations", action="store_true")
    measure.set_defaults(func=cmd_measure)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
