"""Component checks run as dependencies of the quick gate."""

import contextlib
import io
import json
import os
import shutil
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

from gate import classify, compare, differences, prepare, run, unique
from large import digest


class Fixtures(unittest.TestCase):
    def test_standard(self):
        root = Path("benchmarks/fixtures/standard")
        self.assertNotIn(
            "release",
            tomllib.loads((root / "Cargo.toml").read_text()).get("profile", {}),
        )
        crates = root / "crates"
        sources = [p.read_text() for p in crates.glob("*/src/*.rs")]
        self.assertIn(sum(s.count("#[test]") for s in sources), range(30, 51))
        self.assertIn("#[test]", (crates / "app/tests/output.rs").read_text())
        self.assertGreaterEqual(
            sum("/// ```\n/// assert_eq!" in s and ");\n/// ```" in s for s in sources),
            2,
        )
        self.assertIn(
            "build",
            tomllib.loads((crates / "app/Cargo.toml").read_text())["dependencies"],
        )
        self.assertIn("build::BUILD_SCRIPT", (crates / "app/src/main.rs").read_text())


class Large(unittest.TestCase):
    def test_large(self):
        with tempfile.TemporaryDirectory() as temp:
            a, b = Path(temp) / "a", Path(temp) / "b"
            for tree in (a, b):
                prepare(tree, "large", "none", None)

            def files(tree):
                return {
                    p.relative_to(tree): p.read_bytes()
                    for p in tree.rglob("*")
                    if p.is_file()
                }

            self.assertEqual(files(a), files(b))
            lock = tomllib.loads((a / "bloomery.lock").read_text())
            self.assertEqual(
                lock["cargo-lock-hash"], digest((a / "Cargo.lock").read_bytes())
            )
            self.assertGreaterEqual(len(lock["manifest-hashes"]), 50)
            reached = set()
            todo = ["app-0.1.0"]
            while todo:
                name = todo.pop()
                if name not in reached:
                    reached.add(name)
                    todo.extend(
                        edge["package"]
                        for edge in lock["packages"][name].get("dependency-edges", [])
                    )
            self.assertEqual(reached, set(lock["contexts"]["app-0.1.0"]["packages"]))
            self.assertIn("itoa-1.0.10", reached)
            self.assertEqual(len([p for p in reached if p.startswith("stub")]), 400)


class Decisions(unittest.TestCase):
    def test_boundary(self):
        for metric in ("allocated_bytes", "thunks", "derivations", "fetches", "rustc"):
            key = "linux.simple.baseline.check." + metric
            decision = {"schema_version": 1, "accepted": {key: 100}}
            for value in [97, 98, 99, 100, 101, 102, 103]:
                with contextlib.redirect_stderr(io.StringIO()) as notes:
                    errors = compare({key: value}, decision)
                evaluator = metric in ("allocated_bytes", "thunks")
                self.assertEqual(
                    bool(errors), value > 102 if evaluator else value != 100
                )
                self.assertEqual(
                    "tighten" in notes.getvalue(), evaluator and value < 98
                )
                if errors:
                    self.assertIn(
                        f"{key} measured {value}, budget 100, tolerance", errors[0]
                    )

    def test_schema(self):
        with self.assertRaises(ValueError):
            json.loads('{"a":1,"a":2}', object_pairs_hook=unique)
        for data in [
            {},
            {"schema_version": 2, "accepted": {}},
            {"schema_version": 1, "accepted": {}, "unknown": 1},
        ]:
            with self.assertRaises(ValueError):
                compare({}, data)
        key = "linux.simple.baseline.check.fetches"
        for accepted in [
            {},
            {key: False},
            {key: -1},
            {key: 1.0},
            {key: 1, key + ".old": 1},
        ]:
            self.assertTrue(
                compare({key: 1}, {"schema_version": 1, "accepted": accepted})
            )


class Identities(unittest.TestCase):
    def test_swap(self):
        error = differences(["app", "new"], ["app", "old"])[0]
        self.assertIn("missing ['old']", error)
        self.assertIn("unexpected ['new']", error)
        self.assertTrue(differences([], ["old", "old"]))
        self.assertTrue(differences({"row": []}, {}))

    def test_roles(self):
        for name, compile_unit, fetch in [
            ("compile-build-script-build", True, False),
            ("build-script-build", False, False),
            ("demo-test", True, False),
            ("demo.crate", False, True),
            ("wrapper", False, False),
        ]:
            drv = {
                "name": name,
                "outputs": {"out": {"hash": "sha256"} if fetch else {}},
                "env": {"RUSTC": "rustc"},
            }
            self.assertEqual(classify(drv), (name, compile_unit, fetch))


class Isolation(unittest.TestCase):
    def test_ifd(self):
        expr = 'builtins.readFile (derivation {name="probe";system="x86_64-linux";builder="/bin/false";})'
        probe = subprocess.run(
            ["nix-instantiate", "--eval", "--read-write-mode", "--expr", expr],
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(probe.returncode, 0)
        self.assertIn("allow-import-from-derivation", probe.stderr)

    def test_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            shutil.copytree(Path.cwd(), root)
            for p in [root, *root.rglob("*")]:
                p.chmod(0o755 if p.is_dir() else 0o644)
            harness = root / "benchmarks/harness"
            harness.mkdir()
            for name in ["scenarios", "derivations"]:
                (harness / (name + ".json")).write_text(
                    Path(os.environ[name]).read_text()
                )

            def identity():
                return run(
                    "nix-instantiate",
                    "--eval",
                    "--read-write-mode",
                    "--strict",
                    os.environ["recipe"],
                    "--arg",
                    "root",
                    root,
                )

            # Evaluate with no root locks, then with unreadable-as-data
            # replacements. The private store has no root flake inputs.
            baseline = identity()
            for name in ["flake.lock", "Cargo.lock", "bloomery.lock"]:
                lock = root / name
                self.assertFalse(lock.exists())
                lock.write_text("invalid lock")
                self.assertEqual(identity(), baseline, name)
            for path in [
                "lib/test-package.nix",
                "lib/test-lock.nix",
                "lib/check-catalog-budget.json",
                "packages/rust/bins/new-crate/Cargo.toml",
                "packages/rust/bins/test-runner/tests/new.rs",
                "README.md",
                "lib/graph.test.nix",
                "packages/rust/bins/cli/src/example.rs",
            ]:
                p = root / path
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text("unrelated edit")
                self.assertEqual(identity(), baseline)
            for path in [
                "lib/default.nix",
                "benchmarks/quick/tools/Cargo.lock",
                "packages/rust/bins/test-runner/Cargo.toml",
                "benchmarks/fixtures/simple/Cargo.toml",
                "benchmarks/quick/gate.py",
                "benchmarks/quick/budgets.json",
                "benchmarks/harness/scenarios.json",
                "benchmarks/harness/derivations.json",
            ]:
                p = root / path
                original = p.read_text()
                p.write_text(
                    original.replace("member-source", "changed")
                    if path.startswith("benchmarks/harness")
                    else original + "\n"
                )
                self.assertNotEqual(identity(), baseline, path)
                p.write_text(original)


if __name__ == "__main__":
    unittest.main()
