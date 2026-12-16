"""Measure fixture derivations in a private, offline Nix store."""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from large import generate

QUICK = Path("benchmarks/quick")
STORE = Path(os.environ["NIX_STORE_DIR"])


def unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate key")
    return result


def read(path):
    return json.loads(path.read_text(), object_pairs_hook=unique)


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs)


def prepare(root, fixture, mutation, target):
    base = "standard" if fixture.startswith("standard") else "simple"
    shutil.copytree(Path("benchmarks/fixtures") / base, root)
    for path in root.rglob("*"):
        path.chmod(0o755 if path.is_dir() else 0o644)
    root.chmod(0o755)
    if fixture == "standard-members":
        with (root / ".bloomery/config.toml").open("a") as config:
            config.write("\n[build]\nunify = false\n")
    if mutation == "source-nonce":
        with (root / target).open("a") as source:
            source.write("\n// benchmark-nonce: fixed\n")
    elif mutation == "readme":
        (root / "README.md").write_text("Unselected prose")
    elif mutation != "none":
        patch = (QUICK / f"{base}-{mutation}.patch").resolve()
        run("patch", "-p1", "-F0", "-i", patch, cwd=root)
    if fixture == "large":
        generate(root)


def classify(drv):
    name = drv["name"].replace("extra_fixed", "extra_<nonce>")
    fetch = any("hash" in out for out in drv["outputs"].values())
    env = drv["env"]
    binary = f"{env.get('CARGO_PKG_NAME')}-{env.get('CARGO_PKG_VERSION')}"
    compile_unit = (
        name.startswith(("rust-crate-", "compile-build-script-"))
        or name == binary
        or (name.endswith(("-test", "-check")) and "RUSTC" in env)
    )
    features = re.search(
        r"^ACTIVE_FEATURES=\((.*)\)", drv["env"].get("configurePhase", ""), re.M
    )
    if features and features[1]:
        name += "[" + ",".join(features[1].split()) + "]"
    return name, compile_unit, fetch


class Graph:
    def __init__(self):
        self.units = {}
        self.inputs = {}
        self.contexts = {}

    def load(self, roots):
        # Follow Bloomery's crate, script and registry edges only. Stop before
        # build tools, their own Rust dependencies and the stdenv closure.
        pending = set(roots)
        seen = set()
        while pending:
            missing = pending - self.units.keys()
            if missing:
                drvs = json.loads(
                    run("nix", "derivation", "show", *(STORE / key for key in missing))
                )["derivations"]
                assert drvs.keys() == missing
                for key, drv in drvs.items():
                    self.units[key] = classify(drv)
                    self.inputs[key] = {
                        dep
                        for dep in drv["inputs"]["drvs"]
                        if dep.partition("-")[2].startswith(
                            ("rust-crate-", "build-script-", "compile-build-script-")
                        )
                        or dep.endswith(".crate.drv")
                    }
                    assert not (STORE / Path(drv["env"]["out"]).name).exists()
            seen.update(pending)
            pending = set().union(*(self.inputs[key] for key in pending)) - seen
        return seen

    def evaluate(self, fixture, rows, metrics):
        with tempfile.TemporaryDirectory() as tmp:
            roots = []
            for row, mutation, target in rows:
                root = Path(tmp) / row / "fixture"
                prepare(root, fixture, mutation, target)
                roots.append(root)
            # Preserve the isolated baseline projection and its statistics.
            # All edited roots can share one evaluator and its imports.
            stats = Path(tmp) / "stats"
            if rows[0][0] == "baseline":
                args = [sys.argv[1], "--arg", "fixture", roots[0], "-A", "identities"]
            else:
                args = [
                    "--expr",
                    "{graph, source, roots}: map (fixture: (import graph {inherit source fixture;}).identities) roots",
                    "--arg",
                    "graph",
                    sys.argv[1],
                    "--arg",
                    "roots",
                    "[ " + " ".join(map(str, roots)) + " ]",
                ]
            output = run(
                "nix-instantiate",
                *args,
                "--arg",
                "source",
                Path.cwd(),
                "--eval",
                "--read-write-mode",
                "--strict",
                "--json",
                "--option",
                "allow-import-from-derivation",
                "false",
                env=dict(
                    os.environ, NIX_SHOW_STATS="1", NIX_SHOW_STATS_PATH=str(stats)
                ),
            )
            data = json.loads(output)
            if rows[0][0] == "baseline":
                cost = read(stats)
                metrics[f"{fixture}.baseline.combined.thunks"] = cost["nrThunks"]
                metrics[f"{fixture}.baseline.combined.allocated_bytes"] = cost["gc"][
                    "totalBytes"
                ]
                return {"baseline": data}
            return dict(zip((row[0] for row in rows), data, strict=True))

    def measure(self, data):
        graphs = {}
        for graph, field in [("build", "packages"), ("check", "checks")]:
            roots = [Path(p).name for p in data[field].values()]
            assert roots
            graphs[graph] = self.load(roots)
            self.contexts[graph] = {
                k: self.load([Path(p).name]) for k, p in data[field].items()
            }
        return graphs, data["packages"]["app"], data["checks"]["app:test"]

    def matrix(self, fixture, rows, metrics):
        baseline = self.evaluate(fixture, [("baseline", "none", None)], metrics)
        base, app, test = self.measure(baseline["baseline"])
        edits = list(rows)
        if fixture == "simple":
            edits.append(("readme", "readme", None))
        observations = self.evaluate(fixture, edits, metrics)
        expected = {}
        if fixture == "simple":
            control, _, _ = self.measure(observations["readme"])
            assert control["build"] == base["build"]
        if fixture == "standard-members":
            utils = {
                self.units[p][0] for p in base["check"] if "-rust-crate-util-" in p
            }
            assert any("[leaf]" in u for u in utils) and any(
                "[shared]" in u for u in utils
            ), utils
        for row in ["baseline", *(r[0] for r in rows)]:
            print(fixture, row, file=sys.stderr, flush=True)
            if row == "baseline":
                graphs = base
            else:
                edited, binary, suite = self.measure(observations[row])
                graphs = {g: edited[g] - base[g] for g in base}
                if row == "no-change":
                    assert edited == base
                else:
                    assert any(graphs.values()), row
                if row == "test-only":
                    assert app == binary and test != suite
                if row == "feature-toggle":
                    assert any("-rust-crate-util-" in p for p in graphs["build"])
                expected[row] = {}
            for graph, paths in graphs.items():
                units = [self.units[p] for p in paths]
                prefix = f"{fixture}.{row}.{graph}"
                metrics[prefix + ".derivations"] = len(units)
                metrics[prefix + ".fetches"] = sum(u[2] for u in units)
                if row != "baseline":
                    metrics[prefix + ".rustc"] = sum(u[1] for u in units)
                    names = []
                    for path in paths:
                        name = self.units[path][0]
                        if sum(u[0] == name for u in units) > 1:
                            contexts = {
                                k.split(":")[0]
                                for k, v in self.contexts[graph].items()
                                if path in v
                            }
                            name += "@" + ",".join(sorted(contexts))
                        names.append(name)
                    names.sort()
                    assert len(set(names)) == len(names), (prefix, names)
                    expected[row][graph] = names
        return expected


def observe():
    rows = [line.split() for line in Path(sys.argv[2]).read_text().splitlines()]
    rows.extend(
        [
            ("test-only", "source-nonce", "crates/app/tests/output.rs"),
            ("feature-toggle", "feature-toggle", None),
        ]
    )
    ids = [row[0] for row in rows]
    assert len(set(ids)) == len(ids) and "baseline" not in ids
    assert all(re.fullmatch(r"[a-zA-Z0-9_-]+", name) for name in ids)
    metrics = {}
    fixture = sys.argv[3]
    sets = {fixture: Graph().matrix(fixture, rows, metrics)}
    return {"x86_64-linux." + k: v for k, v in metrics.items()}, sets


def compare(metrics, decisions):
    if (
        not isinstance(decisions, dict)
        or decisions.keys() != {"schema_version", "accepted"}
        or type(decisions["schema_version"]) is not int
        or decisions["schema_version"] != 1
    ):
        raise ValueError("invalid budgets.json schema")
    accepted = decisions["accepted"]
    if not isinstance(accepted, dict):
        raise ValueError("invalid accepted map")
    errors = []
    for key in sorted(metrics.keys() | accepted.keys()):
        actual, limit = metrics.get(key), accepted.get(key)
        evaluator = key.endswith((".thunks", ".allocated_bytes"))
        tolerance = 2 if evaluator else 0
        if (
            not re.fullmatch(r"[\w-]+(?:\.[\w-]+){4}", key, re.ASCII)
            or type(limit) is not int
            or limit < 0
            or type(actual) is not int
            or actual < 0
            or actual * 100 > limit * (100 + tolerance)
            or (not evaluator and actual != limit)
        ):
            errors.append(
                f"{key} measured {actual}, budget {limit}, tolerance +{tolerance}%"
            )
        elif actual * 100 < limit * 98:
            print(f"note: tighten {key} from {limit} to {actual}", file=sys.stderr)
    return errors


def differences(actual, expected, prefix=""):
    if isinstance(actual, dict) and isinstance(expected, dict):
        return [
            message
            for k in sorted(actual.keys() | expected.keys())
            for message in differences(actual.get(k), expected.get(k), f"{prefix}.{k}")
        ]
    if (
        isinstance(actual, list)
        and isinstance(expected, list)
        and expected == sorted(set(expected))
    ):
        if actual == expected:
            return []
        return [
            f"{prefix} missing {sorted(set(expected) - set(actual))}, unexpected {sorted(set(actual) - set(expected))}"
        ]
    return [f"{prefix} missing, obsolete or invalid rebuild decision"]


if __name__ == "__main__":
    if sys.argv[1] != "compare":
        print(json.dumps(observe(), sort_keys=True))
        sys.exit(0)
    metrics, sets = {}, {}
    for path in sys.argv[3:]:
        costs, identities = read(Path(path))
        assert not (sets.keys() & identities.keys())
        metrics.update(costs)
        sets.update(identities)
    print(json.dumps([metrics, sets], sort_keys=True, indent=2))
    errors = compare(metrics, read(QUICK / "budgets.json")) + differences(
        sets, read(Path(sys.argv[2]))
    )
    if errors:
        sys.exit(
            "\n".join(
                errors
                + [
                    "Review and update benchmarks/quick/budgets.json and benchmarks/harness/derivations.json with the causal change, then rerun nix run .#bloomery:dev -- check --check '*:benchmarks:quick'"
                ]
            )
        )
