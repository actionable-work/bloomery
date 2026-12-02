#!/usr/bin/env python3
"""Aggregate hyperfine benchmark results into a current-state report and history log."""

from __future__ import annotations

import argparse
import json
import os
import platform
import subprocess
from datetime import datetime, timezone
from pathlib import Path


def _run(command: list[str]) -> str:
    try:
        completed = subprocess.run(command, capture_output=True, text=True, check=True)
    except (OSError, subprocess.CalledProcessError):
        return ""
    return completed.stdout.strip()


def collect_machine() -> dict:
    """Return the CPU model, core counts, memory, and kernel for this machine."""
    cpu_model = "unknown"
    logical_cores = os.cpu_count() or 1
    physical_cores = logical_cores

    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass

    sockets = 1
    cores_per_socket = None
    for line in _run(["lscpu"]).splitlines():
        key, _, value = line.partition(":")
        value = value.strip()
        if key.startswith("Model name") and value:
            cpu_model = value
        elif key.startswith("Socket(s)"):
            try:
                sockets = int(value)
            except ValueError:
                pass
        elif key.startswith("Core(s) per socket"):
            try:
                cores_per_socket = int(value)
            except ValueError:
                pass
        elif key.startswith("CPU(s)") and "NUMA" not in key:
            try:
                logical_cores = int(value)
            except ValueError:
                pass
    if cores_per_socket is not None:
        physical_cores = cores_per_socket * sockets

    memory_bytes = 0
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal:"):
                memory_bytes = int(line.split()[1]) * 1024
                break
    except OSError:
        pass
    if memory_bytes == 0:
        try:
            memory_bytes = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
        except (ValueError, OSError):
            memory_bytes = 0

    return {
        "kernel": platform.release(),
        "cpu_model": cpu_model,
        "physical_cores": physical_cores,
        "logical_cores": logical_cores,
        "memory_bytes": memory_bytes,
    }


def build_meta(
    environment: dict | None = None,
    builders: dict | None = None,
    declarations: dict | None = None,
) -> dict:
    return {
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "machine": collect_machine(),
        "environment": environment or {},
        "builders": builders or {},
        "declarations": declarations or {},
    }


def load_results(paths: list[Path]) -> list[dict]:
    """Read hyperfine exports named ``<mode>.<fixture>.<builder>.<scenario>.<variant>.json``."""
    results = []
    for path in paths:
        parts = path.name[: -len(".json")].split(".")
        if len(parts) != 5:
            raise SystemExit(f"unexpected result filename '{path.name}'")
        mode, fixture, builder, scenario, variant = parts
        text = path.read_text()
        if not text.strip():
            continue
        try:
            data = json.loads(text)
        except json.JSONDecodeError:
            continue
        entries = data.get("results", [])
        if not entries:
            continue
        wall = entries[0].get("summary", {}).get("time_wall_clock")
        if data.get("schema_version") != 2 or wall is None:
            raise SystemExit(f"{path.name} is not a hyperfine schema 2 export with a wall-clock summary")
        mean = wall["mean"]
        stddev = wall.get("stddev")
        results.append(
            {
                "mode": mode,
                "fixture": fixture,
                "builder": builder,
                "scenario": scenario,
                "variant": variant,
                "runs": wall.get("count") or 1,
                "mean": mean,
                "median": wall.get("median") or mean,
                "stddev": 0.0 if stddev is None else stddev,
                "min": wall.get("min") or mean,
                "max": wall.get("max") or mean,
            }
        )
    return sorted(
        results,
        key=lambda item: (
            MODE_ORDER.get(item["mode"], len(MODE_ORDER)),
            item["mode"],
            item["fixture"],
            item["scenario"],
            item["variant"],
            item["builder"],
        ),
    )


def _human_bytes(value: int) -> str:
    if not value:
        return "unknown"
    return f"{value / (1024 ** 3):.1f} GiB"


MODE_ORDER = {"idiomatic": 0, "equivalent": 1}

COVERAGE_KINDS = ("test", "clippy", "doc", "doctest")
COVERAGE_NAMES = {"test": "tests", "clippy": "clippy", "doc": "docs", "doctest": "doctests"}


def _declaration(declarations: dict, mode: str, builder: str) -> dict | None:
    """The builder's recorded ``lib.benchmark`` declaration for the mode."""
    return declarations.get(mode, {}).get(builder)


def _covers(declaration: dict, kind: str) -> bool:
    return bool(declaration["coverage"].get(kind))


def check_marker(declarations: dict, mode: str, builder: str) -> str:
    """`*` when the check suite omits clippy or docs."""
    declaration = _declaration(declarations, mode, builder)
    if declaration is None:
        return ""
    if not (_covers(declaration, "clippy") and _covers(declaration, "doc")):
        return "*"
    return ""


def _coverage(declarations: dict, mode: str, builder: str) -> str:
    declaration = _declaration(declarations, mode, builder)
    if declaration is None:
        return "unknown"
    covered = [kind for kind in COVERAGE_KINDS if _covers(declaration, kind)]
    return ", ".join(covered) if covered else "package build only"


def _join(items: list[str]) -> str:
    """`a`, `a or b`, or `a, b, or c`."""
    if len(items) <= 2:
        return " or ".join(items)
    return ", ".join(items[:-1]) + f", or {items[-1]}"


def recorded_gaps(meta: dict, mode: str, builders: list[str]) -> list[str]:
    """Mode-wide gaps, each builder's missing coverage, then its declared gaps."""
    declarations = meta.get("declarations", {})
    gaps = list(meta.get("environment", {}).get("mode_gaps", {}).get(mode, []))
    for builder in builders:
        declaration = _declaration(declarations, mode, builder)
        if declaration is None:
            continue
        missing = [COVERAGE_NAMES[kind] for kind in COVERAGE_KINDS if not _covers(declaration, kind)]
        if missing:
            gaps.append(f"{builder} runs no {_join(missing)}.")
        gaps.extend(declaration["gaps"])
    return gaps


def format_ratio(item: dict, baseline: dict | None, marker: str = "") -> str:
    """Ratio of means to Bloomery; `~` marks a difference within one stddev."""
    if not baseline or not baseline["mean"]:
        return "n/a"
    ratio = item["mean"] / baseline["mean"]
    noise = item is not baseline and abs(item["mean"] - baseline["mean"]) < max(
        item["stddev"], baseline["stddev"]
    )
    return f"{'~' if noise else ''}{ratio:.2f}x{marker}"


def _summary_table(declarations: dict, mode: str, results: list[dict]) -> list[str]:
    builders = sorted({item["builder"] for item in results})
    others = [builder for builder in builders if builder != "bloomery"]
    scenarios = sorted({f"{item['scenario']}.{item['variant']}" for item in results})
    by_key = {
        (item["builder"], f"{item['scenario']}.{item['variant']}"): item for item in results
    }
    header = ["Scenario", "Bloomery (s)", *others]
    lines = [
        "|" + "|".join(f" {column} " for column in header) + "|",
        "|" + "|".join(" --- " for _ in header) + "|",
    ]
    for scenario in scenarios:
        baseline = by_key.get(("bloomery", scenario))
        check = scenario.endswith(".check")
        row = [scenario, f"{baseline['mean']:.3f}" if baseline else "n/a"]
        for builder in others:
            item = by_key.get((builder, scenario))
            marker = check_marker(declarations, mode, builder) if check else ""
            row.append(format_ratio(item, baseline, marker) if item else "n/a")
        lines.append("|" + "|".join(f" {cell} " for cell in row) + "|")
    return lines


def _feature_matrix(declarations: dict, mode: str, builders: list[str]) -> list[str]:
    lines = [
        "### Feature matrix",
        "",
        "What each tool's `check` variant covers in this mode:",
        "",
        "| Tool | Package | Tests | Clippy | Docs | Doctests | Granularity |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for builder in builders:
        declaration = _declaration(declarations, mode, builder)
        if declaration is None:
            continue
        cells = ["yes", *("yes" if _covers(declaration, kind) else "no" for kind in COVERAGE_KINDS)]
        lines.append(f"| {builder} | {' | '.join(cells)} | {declaration['granularity']} |")
    lines += [
        "",
        "`per-crate` tools expose a separate derivation for each workspace crate;",
        "`workspace` tools build the whole workspace in one derivation.",
        "",
    ]
    return lines


def _compiler_settings(meta: dict, mode: str, builders: list[str]) -> list[str]:
    declarations = meta.get("declarations", {})
    lines = [
        "### Compiler settings",
        "",
        "| Tool | Linker | Codegen units | Test binaries | Toolchain |",
        "| --- | --- | --- | --- | --- |",
    ]
    for builder in builders:
        declaration = _declaration(declarations, mode, builder)
        if declaration is None:
            continue
        settings = declaration["settings"]
        lines.append(
            f"| {builder} | {settings['linker']} | {settings['codegenUnits']} "
            f"| {settings['tests']} | {settings['toolchain']} |"
        )
    lines += ["", "Recorded gaps:", ""]
    lines += [f"- {gap}" for gap in recorded_gaps(meta, mode, builders)]
    lines += [""]
    return lines


def _coverage_note(declarations: dict, mode: str, results: list[dict]) -> list[str]:
    builders = sorted({item["builder"] for item in results})
    described = "; ".join(f"`{builder}` ({_coverage(declarations, mode, builder)})" for builder in builders)
    return [f"Check coverage in the `check` variant: {described}."]


def _details_table(declarations: dict, mode: str, results: list[dict]) -> list[str]:
    lines = [
        "| Builder | Scenario | Runs | Mean (s) | Median (s) | Stddev (s) | Min (s) | Max (s) | Ratio to Bloomery |",
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    baselines = {
        (item["scenario"], item["variant"]): item
        for item in results
        if item["builder"] == "bloomery"
    }
    for item in results:
        baseline = baselines.get((item["scenario"], item["variant"]))
        marker = check_marker(declarations, mode, item["builder"]) if item["variant"] == "check" else ""
        ratio = format_ratio(item, baseline, marker)
        scenario = f"{item['scenario']}.{item['variant']}"
        lines.append(
            f"| {item['builder']} | {scenario} | {item['runs']} | {item['mean']:.3f} "
            f"| {item['median']:.3f} | {item['stddev']:.3f} | {item['min']:.3f} "
            f"| {item['max']:.3f} | {ratio} |"
        )
    return lines


def _mode_section(
    meta: dict, mode: str, description: str, results: list[dict], fixtures: dict
) -> list[str]:
    declarations = meta.get("declarations", {})
    builders = sorted({item["builder"] for item in results})
    lines = [f"## Mode: {mode}", ""]
    if description:
        lines += [description, ""]
    lines += _feature_matrix(declarations, mode, builders)
    lines += _compiler_settings(meta, mode, builders)
    lines += [
        "### Summary",
        "",
        "Values are the ratio of means to Bloomery (lower is faster); Bloomery's",
        "absolute mean is shown in seconds. `~` marks a ratio whose means differ by",
        "less than the larger standard deviation. `*` marks a `check` suite without",
        "clippy or docs.",
        "",
    ]
    fixture_ids = sorted({item["fixture"] for item in results})
    for fixture in fixture_ids:
        subset = [item for item in results if item["fixture"] == fixture]
        lines += [f"#### {fixture}", ""]
        if fixtures.get(fixture):
            lines += [fixtures[fixture], ""]
        lines += _coverage_note(declarations, mode, subset)
        lines += [""]
        lines += _summary_table(declarations, mode, subset)
        lines += [""]
    lines += ["### Details", ""]
    for fixture in fixture_ids:
        subset = [item for item in results if item["fixture"] == fixture]
        lines += [f"#### {fixture}", ""]
        lines += _details_table(declarations, mode, subset)
        lines += [""]
    return lines


def _builder_revision_lines(builders: dict) -> list[str]:
    lines = []
    for builder in sorted(builders):
        inputs = ", ".join(f"{name} {rev[:12]}" for name, rev in sorted(builders[builder].items()))
        if inputs:
            lines.append(f"- {builder} inputs: {inputs}")
    return lines


def render_current(meta: dict, results: list[dict]) -> str:
    machine = meta.get("machine", {})
    environment = meta.get("environment", {})
    fixtures = environment.get("fixtures", {})
    scenario_descriptions = environment.get("scenarios", {})
    mode_descriptions = environment.get("modes", {})
    modes = sorted(
        {item["mode"] for item in results},
        key=lambda mode: (MODE_ORDER.get(mode, len(MODE_ORDER)), mode),
    )
    lines = [
        "# Bloomery benchmark current state",
        "",
        f"- Run: {meta.get('timestamp', 'unknown')}",
        f"- Kernel: {machine.get('kernel', 'unknown')}",
        f"- CPU: {machine.get('cpu_model', 'unknown')}",
        (
            f"- Cores: {machine.get('physical_cores', 'unknown')} physical / "
            f"{machine.get('logical_cores', 'unknown')} logical"
        ),
        f"- Memory: {_human_bytes(machine.get('memory_bytes', 0))}",
        f"- Target system: {environment.get('system', 'unknown')}",
        f"- nixpkgs: {environment.get('nixpkgs_revision', 'unknown')}",
        f"- Rust: {environment.get('rust_version', 'unknown')}",
        *_builder_revision_lines(meta.get("builders", {})),
        f"- Modes: {', '.join(modes) or 'none'}",
        f"- max-jobs: {environment.get('max_jobs', 'unknown')}",
        f"- cores: {environment.get('cores', 'unknown')}",
        "",
        "## Process",
        "",
        "Each timed run follows the same loop:",
        "",
        "1. Seed: build the baseline package and checks once per mode/fixture/builder (untimed).",
        "2. Prepare: restore the baseline, apply the mode and the scenario mutation,",
        "   regenerate locks and generated Nix, and delete changed outputs from the",
        "   store (untimed).",
        "3. Measure: run the builder's package build or full flake check (timed).",
        "4. Repeat: `--warmup` warmups and `--runs` measured runs per builder/scenario.",
        "",
        "Scenarios cover no change, one member's source, a shared internal",
        "dependency, an external registry dependency, and a new workspace member.",
        "`build` times the default package; `check` times the builder's check suite.",
        "",
    ]
    if mode_descriptions:
        lines += ["Comparison modes:", ""]
        lines += [
            f"- `{mode}`: {mode_descriptions[mode]}" for mode in modes if mode_descriptions.get(mode)
        ]
        lines += [""]
    if fixtures:
        lines += ["Fixture groups:", ""]
        lines += [
            f"- `{fixture}`: {description}"
            for fixture, description in sorted(fixtures.items())
            if description
        ]
        lines += [""]
    if scenario_descriptions:
        lines += [
            "## Test cases",
            "",
            "Each scenario runs against every fixture group in every mode. `build`",
            "times the default package; `check` times the builder's check suite.",
            "",
            "| Scenario | Variants | Description |",
            "| --- | --- | --- |",
        ]
        for scenario in sorted(scenario_descriptions):
            variants = sorted(
                {item["variant"] for item in results if item["scenario"] == scenario}
            )
            lines.append(
                f"| {scenario} | {', '.join(variants) or 'n/a'} "
                f"| {scenario_descriptions[scenario]} |"
            )
        lines += [""]
    for mode in modes:
        subset = [item for item in results if item["mode"] == mode]
        lines += _mode_section(meta, mode, mode_descriptions.get(mode, ""), subset, fixtures)
    return "\n".join(lines)


def append_history(history_path: Path, meta: dict, results: list[dict]) -> dict:
    if history_path.exists():
        history = json.loads(history_path.read_text())
    else:
        history = {"runs": []}
    history.setdefault("runs", [])
    history["runs"].append(
        {
            "timestamp": meta.get("timestamp", "unknown"),
            "machine": meta.get("machine", {}),
            "environment": meta.get("environment", {}),
            "builders": meta.get("builders", {}),
            "results": results,
        }
    )
    history_path.write_text(json.dumps(history, indent=2, sort_keys=True) + "\n")
    return history


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--results-dir", type=Path, default=Path("benchmarks/results"))
    parser.add_argument("--meta", type=Path, default=None)
    parser.add_argument("--emit-meta", type=Path, default=None)
    parser.add_argument("--current", type=Path, default=None)
    parser.add_argument("--history", type=Path, default=None)
    parser.add_argument("results", nargs="*", type=Path)
    args = parser.parse_args(argv)

    if args.emit_meta is not None:
        args.emit_meta.write_text(json.dumps(build_meta(), indent=2, sort_keys=True) + "\n")
        return 0

    meta = json.loads(args.meta.read_text()) if args.meta else build_meta()
    if args.results:
        paths = args.results
    else:
        paths = sorted((args.results_dir / "raw").glob("*.json"))
    results = load_results(paths)

    current = args.current or (args.results_dir / "current.md")
    history = args.history or (args.results_dir / "history.json")
    current.parent.mkdir(parents=True, exist_ok=True)
    current.write_text(render_current(meta, results))
    append_history(history, meta, results)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
