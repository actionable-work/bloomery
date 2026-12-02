#!/usr/bin/env python3
"""Unit tests for the benchmark harness and report helpers."""

from __future__ import annotations

import shutil
import sys
import tempfile
import argparse
import json
import subprocess
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import harness
import report


class FixtureRepo(unittest.TestCase):
    """A temporary repository holding one fixture group."""

    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.fixture = {"id": "simple", "path": "benchmarks/fixtures/simple"}
        self.space = self.repo / self.fixture["path"]
        (self.space / "crates/util/src").mkdir(parents=True)
        self.manifest().write_text('itoa = "=1.0.10"\n')
        (self.space / "crates/util/src/lib.rs").write_text("// baseline\n")
        self.snapshot = self.repo / "benchmarks/.work/baseline-simple"

    def manifest(self) -> Path:
        return self.space / "Cargo.toml"

    def interrupt_after_mutation(self) -> None:
        """Leave a mutation behind the way an interrupted run does."""
        harness.mark_mutated(self.repo, self.fixture)
        self.manifest().write_text('itoa = "=1.0.9"\n')
        (self.space / "crates/util/src/lib.rs").write_text("// baseline\n// nonce\n")


class BaselineSnapshotTest(FixtureRepo):
    def test_first_run_creates_snapshot_from_fixture(self) -> None:
        harness.restore_baseline(self.repo, self.fixture)
        self.assertTrue(self.snapshot.is_dir())
        self.assertEqual(self.manifest().read_text(), 'itoa = "=1.0.10"\n')

    def test_restore_discards_leftover_mutation(self) -> None:
        harness.restore_baseline(self.repo, self.fixture)
        self.interrupt_after_mutation()

        harness.restore_baseline(self.repo, self.fixture)

        self.assertEqual(self.manifest().read_text(), 'itoa = "=1.0.10"\n')
        self.assertEqual(
            (self.snapshot / "Cargo.toml").read_text(), 'itoa = "=1.0.10"\n'
        )
        self.assertNotIn("nonce", (self.space / "crates/util/src/lib.rs").read_text())
        self.assertFalse(harness.mutation_marker(self.repo, self.fixture).exists())

    def test_refresh_adopts_current_fixture(self) -> None:
        harness.restore_baseline(self.repo, self.fixture)
        self.manifest().write_text('itoa = "=1.0.9"\n')

        harness.restore_baseline(self.repo, self.fixture, refresh=True)

        self.assertEqual(
            (self.snapshot / "Cargo.toml").read_text(), 'itoa = "=1.0.9"\n'
        )
        self.assertEqual(self.manifest().read_text(), 'itoa = "=1.0.9"\n')


class FixtureEditTest(FixtureRepo):
    def test_hand_edit_stops_the_run_and_is_kept(self) -> None:
        harness.restore_baseline(self.repo, self.fixture)
        self.manifest().write_text('itoa = "=1.0.11"\n')

        with self.assertRaises(SystemExit) as stopped:
            harness.restore_baseline(self.repo, self.fixture)

        self.assertIn("Cargo.toml", str(stopped.exception))
        self.assertEqual(self.manifest().read_text(), 'itoa = "=1.0.11"\n')
        self.assertEqual((self.snapshot / "Cargo.toml").read_text(), 'itoa = "=1.0.10"\n')

    def test_refresh_refuses_an_interrupted_fixture(self) -> None:
        harness.restore_baseline(self.repo, self.fixture)
        self.interrupt_after_mutation()
        with self.assertRaises(SystemExit):
            harness.restore_baseline(self.repo, self.fixture, refresh=True)

    def test_restores_a_fixture_removed_mid_reset(self) -> None:
        harness.restore_baseline(self.repo, self.fixture)
        harness.mark_mutated(self.repo, self.fixture)
        shutil.rmtree(self.space)

        harness.restore_baseline(self.repo, self.fixture)

        self.assertEqual(self.manifest().read_text(), 'itoa = "=1.0.10"\n')


class BuiltDerivationsTest(unittest.TestCase):
    def test_extracts_and_deduplicates(self) -> None:
        output = (
            "building '/nix/store/aaa-app.drv'...\n"
            "building '/nix/store/bbb-util.drv'...\n"
            "building '/nix/store/aaa-app.drv'...\n"
            "some other line\n"
        )
        self.assertEqual(
            harness.built_derivations(output),
            ["/nix/store/aaa-app.drv", "/nix/store/bbb-util.drv"],
        )

    def test_normalizes_stable_names(self) -> None:
        self.assertEqual(
            harness.derivation_name(
                "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app-0.1.0.drv"
            ),
            "app-0.1.0",
        )
        self.assertEqual(
            harness.derivation_name(
                "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-rust-crate-extra_deadbeef-0.1.0.drv"
            ),
            "rust-crate-extra_<nonce>-0.1.0",
        )
        self.assertEqual(
            harness.normalized_derivations(
                [
                    "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app.drv",
                    "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-app.drv",
                ]
            ),
            ["app"],
        )


class ModeConfigTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.fixture = {"id": "simple", "path": "benchmarks/fixtures/simple"}
        self.config = self.repo / self.fixture["path"] / ".bloomery/config.toml"
        self.config.parent.mkdir(parents=True)
        self.config.write_text("version = 2\n\n[checks]\nenable = true\n")
        self.mode = {"id": "equivalent", "path": "benchmarks/modes/equivalent"}
        self.mode_dir = self.repo / self.mode["path"]
        self.mode_dir.mkdir(parents=True)

    def test_mode_config_replaces_the_fixture_config(self) -> None:
        mode_config = 'version = 2\n\n[build.toolchain]\nlinker = "system"\n'
        (self.mode_dir / "bloomery-config.toml").write_text(mode_config)
        harness.apply_mode(self.repo, self.fixture, self.mode)
        self.assertEqual(self.config.read_text(), mode_config)

    def test_mode_without_config_fails(self) -> None:
        with self.assertRaises(SystemExit):
            harness.apply_mode(self.repo, self.fixture, self.mode)

    def test_labels_lead_with_mode(self) -> None:
        self.assertEqual(
            harness.label(self.mode, self.fixture, "crane", {"id": "no-change"}, "build"),
            "equivalent.simple.crane.no-change.build",
        )


class LockChangesTest(unittest.TestCase):
    REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"

    def test_allows_declared_registry_change(self) -> None:
        before = {("itoa", "1.0.10", self.REGISTRY), ("util", "0.1.0", None)}
        after = {("itoa", "1.0.9", self.REGISTRY), ("util", "0.1.0", None)}
        self.assertEqual(
            harness.unexpected_lock_changes(before, after, {"packages": {"itoa": "1.0.9"}}),
            [],
        )

    def test_rejects_unrelated_drift(self) -> None:
        before = {("itoa", "1.0.10", self.REGISTRY), ("hyper", "1.11.1", self.REGISTRY)}
        after = {("itoa", "1.0.9", self.REGISTRY), ("hyper", "1.12.0", self.REGISTRY)}
        problems = harness.unexpected_lock_changes(
            before, after, {"packages": {"itoa": "1.0.9"}}
        )
        self.assertEqual(problems, ["added hyper 1.12.0", "removed hyper 1.11.1"])

    def test_rejects_dropping_a_second_entry_of_a_declared_package(self) -> None:
        before = {("itoa", "1.0.10", self.REGISTRY), ("itoa", "0.4.8", self.REGISTRY)}
        after = {("itoa", "1.0.9", self.REGISTRY)}
        self.assertEqual(
            harness.unexpected_lock_changes(before, after, {"packages": {"itoa": "1.0.9"}}),
            ["added itoa 1.0.9", "removed itoa 0.4.8", "removed itoa 1.0.10"],
        )

    def test_member_addition_cannot_reversion_a_path_package(self) -> None:
        before = {("util", "0.1.0", None)}
        after = {("util", "0.2.0", None)}
        self.assertEqual(
            harness.unexpected_lock_changes(before, after, {"members": True}),
            ["added util 0.2.0", "removed util 0.1.0"],
        )

    def test_allows_new_member_only_when_declared(self) -> None:
        before = {("app", "0.1.0", None)}
        after = {("app", "0.1.0", None), ("extra_deadbeef", "0.1.0", None)}
        self.assertEqual(harness.unexpected_lock_changes(before, after, {"members": True}), [])
        self.assertEqual(
            harness.unexpected_lock_changes(before, after, {"members": False}),
            ["added extra_deadbeef 0.1.0"],
        )


class DeclarationReportTest(unittest.TestCase):
    """The report's coverage, settings, markers, and gaps follow the recorded declarations."""

    def declaration(self, **coverage) -> dict:
        return {
            "coverage": {"test": ["t"], "clippy": [], "doc": [], "doctest": [], **coverage},
            "granularity": "workspace",
            "settings": {"linker": "mold", "codegenUnits": 7, "tests": "release", "toolchain": "custom"},
            "gaps": ["declared gap"],
        }

    def meta(self, declaration: dict) -> dict:
        return {
            "environment": {"mode_gaps": {"equivalent": ["mode gap"]}},
            "declarations": {"equivalent": {"tool": declaration}},
        }

    def test_feature_matrix_and_marker_follow_coverage(self) -> None:
        bare = self.meta(self.declaration())
        full = self.meta(self.declaration(clippy=["c"], doc=["d"], doctest=["t"]))
        self.assertIn("| tool | yes | yes | no | no | no | workspace |", report._feature_matrix(bare["declarations"], "equivalent", ["tool"]))
        self.assertEqual(report.check_marker(bare["declarations"], "equivalent", "tool"), "*")
        self.assertEqual(report.check_marker(full["declarations"], "equivalent", "tool"), "")
        self.assertEqual(report._coverage(full["declarations"], "equivalent", "tool"), "test, clippy, doc, doctest")

    def test_settings_and_gaps_follow_the_declaration(self) -> None:
        lines = report._compiler_settings(self.meta(self.declaration()), "equivalent", ["tool"])
        self.assertIn("| tool | mold | 7 | release | custom |", lines)
        self.assertEqual(
            report.recorded_gaps(self.meta(self.declaration()), "equivalent", ["tool"]),
            ["mode gap", "tool runs no clippy, docs, or doctests.", "declared gap"],
        )

    def test_undeclared_builders_are_left_out(self) -> None:
        meta = self.meta(self.declaration())
        self.assertEqual(report.check_marker(meta["declarations"], "idiomatic", "tool"), "")
        self.assertEqual(report.recorded_gaps(meta, "idiomatic", ["tool"]), [])


class LoadResultsTest(unittest.TestCase):
    def export(self, data: dict) -> Path:
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory)
        path = directory / "idiomatic.simple.crane.no-change.build.json"
        path.write_text(json.dumps(data))
        return path

    def test_reads_the_wall_clock_summary(self) -> None:
        wall = {"count": 3, "mean": 2.0, "stddev": 0.1, "median": 1.9, "min": 1.8, "max": 2.3}
        path = self.export({"schema_version": 2, "results": [{"summary": {"time_wall_clock": wall, "time_cpu": {"mean": 9.0}}}]})
        (item,) = report.load_results([path])
        self.assertEqual(
            {key: item[key] for key in ("runs", "mean", "stddev", "median", "min", "max")},
            {"runs": 3, "mean": 2.0, "stddev": 0.1, "median": 1.9, "min": 1.8, "max": 2.3},
        )

    def test_single_run_has_zero_stddev(self) -> None:
        wall = {"count": 1, "mean": 2.0, "stddev": None, "median": 2.0, "min": 2.0, "max": 2.0}
        path = self.export({"schema_version": 2, "results": [{"summary": {"time_wall_clock": wall}}]})
        self.assertEqual(report.load_results([path])[0]["stddev"], 0.0)

    def test_rejects_other_export_schemas(self) -> None:
        path = self.export({"results": [{"mean": 2.0, "times": [2.0]}]})
        with self.assertRaises(SystemExit):
            report.load_results([path])


class RatioTest(unittest.TestCase):
    def test_marks_noise_level_ratio(self) -> None:
        baseline = {"mean": 1.0, "stddev": 0.1}
        self.assertEqual(report.format_ratio({"mean": 1.05, "stddev": 0.02}, baseline), "~1.05x")
        self.assertEqual(report.format_ratio({"mean": 2.0, "stddev": 0.02}, baseline, "*"), "2.00x*")
        self.assertEqual(report.format_ratio(baseline, baseline), "1.00x")


MODE = {"id": "equivalent", "path": "benchmarks/modes/equivalent"}
FIXTURE = {"id": "simple", "path": "benchmarks/fixtures/simple"}
NIXPKGS_REV = "0123456789abcdef0123456789abcdef01234567"


def run_args(**overrides) -> argparse.Namespace:
    values = {
        "system": "x86_64-linux",
        "max_jobs": 3,
        "cores": 5,
        "nixpkgs_rev": NIXPKGS_REV,
        "warmup": 1,
        "runs": 2,
        "record_derivations": False,
    }
    values.update(overrides)
    return argparse.Namespace(**values)


def completed(stdout: str = "", returncode: int = 0) -> subprocess.CompletedProcess:
    return subprocess.CompletedProcess([], returncode, stdout=stdout, stderr="")


class TempRepo(unittest.TestCase):
    """A temporary repository with one fixture and its baseline snapshot."""

    def setUp(self) -> None:
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.space = self.repo / FIXTURE["path"]
        self.snapshot = self.repo / "benchmarks/.work/baseline-simple"
        (self.repo / "benchmarks/harness").mkdir(parents=True)
        (self.repo / "benchmarks/results/logs").mkdir(parents=True)
        for root in (self.space, self.snapshot):
            (root / "crates/app/src").mkdir(parents=True)
            (root / "crates/util/src").mkdir(parents=True)
            (root / "Cargo.toml").write_text(
                '[workspace]\nmembers = [\n  "crates/app",\n  "crates/util",\n]\n\n'
                '[workspace.dependencies]\nitoa = "=1.0.10"\n'
            )
            (root / "crates/app/Cargo.toml").write_text('[package]\nname = "app"\n\n[dependencies]\n')
            (root / "crates/app/src/main.rs").write_text("fn main() {\n}\n")
            (root / "crates/util/src/lib.rs").write_text("// util\n")


class NixInputsTest(unittest.TestCase):
    def test_every_command_overrides_nixpkgs_workspace_and_mode(self) -> None:
        repo = Path("/repo")
        inputs = harness.nix_inputs(repo, FIXTURE, MODE, NIXPKGS_REV)
        pairs = {inputs[i + 1]: inputs[i + 2] for i, arg in enumerate(inputs) if arg == "--override-input"}
        self.assertEqual(pairs["nixpkgs"], f"github:NixOS/nixpkgs/{NIXPKGS_REV}")
        self.assertEqual(pairs["workspace"], "path:/repo/benchmarks/fixtures/simple")
        self.assertEqual(pairs["mode"], "path:/repo/benchmarks/modes/equivalent")
        self.assertIn("--no-write-lock-file", inputs)

    def test_timed_and_prepared_commands_disable_substituters(self) -> None:
        inputs = harness.nix_inputs(Path("/repo"), FIXTURE, MODE, NIXPKGS_REV)
        index = inputs.index("substituters")
        self.assertEqual(inputs[index - 1 : index + 2], ["--option", "substituters", ""])
        command = harness.builder_command(Path("/repo"), MODE, FIXTURE, "crane", "check", run_args())
        self.assertIn("substituters", command)

    def test_only_seeding_may_substitute(self) -> None:
        inputs = harness.nix_inputs(Path("/repo"), FIXTURE, MODE, NIXPKGS_REV, substitute=True)
        self.assertNotIn("substituters", inputs)

    def test_timed_commands_fix_parallelism_and_target_one_system(self) -> None:
        args = run_args()
        build = harness.builder_command(Path("/repo"), MODE, FIXTURE, "crane", "build", args)
        check = harness.builder_command(Path("/repo"), MODE, FIXTURE, "crane", "check", args)
        self.assertEqual(build[:2], ["nix", "build"])
        self.assertTrue(build[2].endswith("#packages.x86_64-linux.default"))
        self.assertEqual(check[:3], ["nix", "flake", "check"])
        for command in (build, check):
            self.assertEqual(command[-4:], ["--max-jobs", "3", "--cores", "5"])
        with self.assertRaises(SystemExit):
            harness.builder_command(Path("/repo"), MODE, FIXTURE, "crane", "bench", args)


class ArgumentsTest(unittest.TestCase):
    def test_parallelism_defaults_to_the_logical_core_count(self) -> None:
        with mock.patch.object(harness.os, "cpu_count", return_value=12):
            args = harness.build_parser().parse_args(["run"])
        self.assertEqual((args.max_jobs, args.cores), (12, 12))
        self.assertEqual(args.system, "x86_64-linux")

    def test_scripts_require_the_measured_nixpkgs_revision(self) -> None:
        with self.assertRaises(SystemExit), mock.patch("sys.stderr"):
            harness.build_parser().parse_args(["measure", "idiomatic", "simple", "crane", "no-change"])
        args = harness.build_parser().parse_args(
            ["measure", "idiomatic", "simple", "crane", "no-change", "check", "--nixpkgs-rev", "abc"]
        )
        self.assertEqual((args.variant, args.nixpkgs_rev), ("check", "abc"))


class RustVersionTest(unittest.TestCase):
    def test_reads_rustc_from_the_measured_nixpkgs(self) -> None:
        with mock.patch.object(harness.subprocess, "run", return_value=completed("1.99.1\n")) as run:
            self.assertEqual(harness.rust_version(NIXPKGS_REV), "rustc 1.99.1")
        self.assertEqual(run.call_args.args[0][-1], f"github:NixOS/nixpkgs/{NIXPKGS_REV}#rustc.version")


class RegenerateTest(TempRepo):
    def test_lock_regeneration_is_minimal_then_syncs_bloomery(self) -> None:
        commands = []
        with (
            mock.patch.object(harness.shutil, "which", side_effect=lambda name: f"/bin/{name}"),
            mock.patch.dict(harness.os.environ, {}, clear=True),
            mock.patch.object(harness, "run_logged", side_effect=lambda log, command, cwd, **_: commands.append(command)),
        ):
            harness.regenerate_derived(self.repo, FIXTURE, self.repo / "prep.log")
        self.assertEqual(commands, [["/bin/cargo", "update", "--workspace"], ["/bin/bloomery", "sync"]])

    def test_missing_bloomery_fails_preparation(self) -> None:
        with (
            mock.patch.object(harness.shutil, "which", side_effect=lambda name: "/bin/cargo" if name == "cargo" else None),
            mock.patch.dict(harness.os.environ, {}, clear=True),
            mock.patch.object(harness, "run_logged"),
            self.assertRaises(SystemExit),
        ):
            harness.regenerate_derived(self.repo, FIXTURE, self.repo / "prep.log")

    def test_generators_run_from_the_measured_builder_subflake(self) -> None:
        def generate(log, command, cwd, **_):
            (cwd / "Cargo.nix").write_text("generated\n")

        with mock.patch.object(harness, "run_logged", side_effect=generate) as run:
            harness.regenerate_codegen(self.repo, FIXTURE, MODE, "crate2nix", self.repo / "prep.log", run_args())
        command = run.call_args.args[1]
        self.assertEqual(command[:3], ["nix", "run", f"git+file://{self.repo}?dir=benchmarks/flakes/crate2nix#apps.x86_64-linux.generate"])
        self.assertEqual(command[-2:], ["--", "generate"])
        self.assertIn(f"github:NixOS/nixpkgs/{NIXPKGS_REV}", command)
        self.assertEqual((self.space / "crate2nix.Cargo.gen").read_text(), "generated\n")

    def test_generator_failure_fails_preparation(self) -> None:
        failure = subprocess.CalledProcessError(1, ["nix", "run"])
        with mock.patch.object(harness, "run_logged", side_effect=failure), self.assertRaises(subprocess.CalledProcessError):
            harness.regenerate_codegen(self.repo, FIXTURE, MODE, "cargo2nix", self.repo / "prep.log", run_args())
        with mock.patch.object(harness, "run_logged"), self.assertRaises(SystemExit):
            harness.regenerate_codegen(self.repo, FIXTURE, MODE, "cargo2nix", self.repo / "prep.log", run_args())


class MutationTest(TempRepo):
    def untouched(self) -> dict[str, str]:
        return {str(path.relative_to(self.space)): path.read_text() for path in self.space.rglob("*") if path.is_file()}

    def test_source_nonce_changes_only_its_target(self) -> None:
        before = self.untouched()
        harness.apply_mutation(self.repo, FIXTURE, {"mutation": "source-nonce", "target": "crates/util/src/lib.rs"})
        after = self.untouched()
        self.assertEqual({name for name in after if after[name] != before.get(name)}, {"crates/util/src/lib.rs"})
        self.assertIn("benchmark-nonce", after["crates/util/src/lib.rs"])

    def test_registry_version_uses_the_declared_lock_change(self) -> None:
        harness.apply_mutation(
            self.repo,
            FIXTURE,
            {"mutation": "registry-version", "target": "Cargo.toml", "lock_changes": {"packages": {"itoa": "1.0.9"}}},
        )
        self.assertIn('itoa = "=1.0.9"', (self.space / "Cargo.toml").read_text())

    def test_member_add_adds_a_fresh_member_wired_into_the_binary(self) -> None:
        harness.apply_mutation(self.repo, FIXTURE, {"mutation": "member-add", "target": None})
        (member,) = self.space.glob("crates/extra_*")
        self.assertIn(f"crates/{member.name}", (self.space / "Cargo.toml").read_text())
        self.assertIn(member.name, (self.space / "crates/app/Cargo.toml").read_text())
        self.assertIn(f"{member.name}::value()", (self.space / "crates/app/src/main.rs").read_text())

    def test_no_change_leaves_the_workspace(self) -> None:
        before = self.untouched()
        harness.apply_mutation(self.repo, FIXTURE, {"mutation": "none", "target": None})
        self.assertEqual(self.untouched(), before)


class RegistryLockTest(TempRepo):
    SCENARIO = {"mutation": "registry-lock", "target": "Cargo.lock", "lock_changes": {"packages": {"clap_lex": "1.1.0"}}}

    def test_re_versions_only_the_declared_package(self) -> None:
        before = (self.space / "Cargo.toml").read_text()
        with (
            mock.patch.object(harness.shutil, "which", return_value="/bin/cargo"),
            mock.patch.object(harness.subprocess, "run", return_value=completed()) as run,
        ):
            harness.apply_mutation(self.repo, FIXTURE, self.SCENARIO)
        run.assert_called_once()
        self.assertEqual(run.call_args.args[0], ["/bin/cargo", "update", "--package", "clap_lex", "--precise", "1.1.0"])
        self.assertEqual(run.call_args.kwargs["cwd"], self.space)
        self.assertEqual((self.space / "Cargo.toml").read_text(), before)

    def test_is_a_dependency_mutation(self) -> None:
        self.assertIn("registry-lock", harness.DEPENDENCY_MUTATIONS)


class ScenarioFixturesTest(TempRepo):
    STANDARD = {"id": "standard", "path": "benchmarks/fixtures/standard"}
    SCOPED = {"id": "scoped", "mutation": "none", "variants": ["build"], "fixtures": ["standard"]}
    EVERYWHERE = {"id": "everywhere", "mutation": "none", "variants": ["build"]}

    def test_unscoped_scenarios_measure_every_fixture(self) -> None:
        self.assertTrue(harness.applies_to(self.EVERYWHERE, FIXTURE))
        self.assertTrue(harness.applies_to(self.EVERYWHERE, self.STANDARD))

    def test_scoped_scenarios_measure_only_their_fixtures(self) -> None:
        self.assertFalse(harness.applies_to(self.SCOPED, FIXTURE))
        self.assertTrue(harness.applies_to(self.SCOPED, self.STANDARD))

    def test_the_matrix_skips_scoped_scenarios_for_other_fixtures(self) -> None:
        raw = self.repo / "benchmarks/results/raw"
        raw.mkdir(parents=True)
        with mock.patch.object(harness, "seed_builder_cache", return_value=False), mock.patch("sys.stderr"):
            failures, _exports, _declarations = harness._run_matrix(
                self.repo, [MODE], [FIXTURE, self.STANDARD], ["crane"], [self.SCOPED, self.EVERYWHERE], raw, self.repo, run_args()
            )
        self.assertEqual(
            sorted(failures),
            [
                "equivalent.simple.crane.everywhere.build",
                "equivalent.standard.crane.everywhere.build",
                "equivalent.standard.crane.scoped.build",
            ],
        )

    def test_scripts_reject_a_fixture_the_scenario_does_not_measure(self) -> None:
        catalog = {"modes": [MODE], "fixtures": [FIXTURE], "scenarios": [self.SCOPED]}
        args = argparse.Namespace(mode=MODE["id"], fixture=FIXTURE["id"], scenario="scoped")
        with mock.patch.object(harness, "load_catalog", return_value=catalog), self.assertRaises(SystemExit):
            harness._lookup(self.repo, args)


class PrepareTest(TempRepo):
    STEPS = ("restore_for_mode", "apply_mutation", "regenerate_derived", "regenerate_codegen", "verify_lock_changes", "evict_changed_outputs")

    def prepare(self, builder: str, mutation: str) -> list[str]:
        calls: list[str] = []
        patches = [mock.patch.object(harness, step, side_effect=lambda *a, step=step, **k: calls.append(step)) for step in self.STEPS]
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        harness.prepare_scenario(self.repo, MODE, FIXTURE, builder, {"id": "s", "mutation": mutation}, "build", run_args())
        return calls

    def test_source_scenarios_restore_then_mutate(self) -> None:
        self.assertEqual(self.prepare("crate2nix", "source-nonce"), ["restore_for_mode", "apply_mutation"])

    def test_dependency_scenarios_regenerate_verify_and_evict(self) -> None:
        self.assertEqual(self.prepare("crate2nix", "registry-version"), list(self.STEPS))
        self.assertEqual(
            self.prepare("crane", "member-add"),
            ["restore_for_mode", "apply_mutation", "regenerate_derived", "verify_lock_changes", "evict_changed_outputs"],
        )


class EvictionTest(TempRepo):
    def test_changed_derivations_are_those_outside_the_baseline_closure(self) -> None:
        with mock.patch.object(harness, "_closure_derivations", return_value={"/a.drv", "/b.drv", "/c.drv"}):
            self.assertEqual(harness._changed_derivations(["/a.drv"], {"/b.drv"}), {"/a.drv", "/c.drv"})

    def test_fixed_output_fetches_are_never_evicted(self) -> None:
        shown = {
            "derivations": {
                "/nix/store/a.drv": {"outputs": {"out": {"path": "/nix/store/a-out"}}},
                "/nix/store/src.drv": {"outputs": {"out": {"path": "/nix/store/src", "hashAlgo": "sha256"}}},
            }
        }
        with mock.patch.object(harness.subprocess, "run", return_value=completed(json.dumps(shown))):
            self.assertEqual(harness._derivation_outputs({"/nix/store/a.drv", "/nix/store/src.drv"}), {"/nix/store/a-out"})

    def evict(self, closure: set[str], deleted: list[str], alive: dict[str, list[str]] | None = None) -> None:
        """Evict with a stubbed store where paths in ``alive`` resist deletion while their referrers exist."""
        alive = alive or {}

        def run(command, **_kwargs):
            if command[:3] == ["nix", "store", "delete"]:
                path = command[3]
                if any(referrer not in deleted for referrer in alive.get(path, [])):
                    return completed(returncode=1)
                deleted.append(path)
                return completed()
            raise AssertionError(command)

        with (
            mock.patch.object(harness, "target_derivations", return_value=["/new.drv"]),
            mock.patch.object(harness, "_closure_derivations", return_value=closure),
            mock.patch.object(harness, "_derivation_outputs", side_effect=lambda drvs: {f"{d}-out" for d in drvs}),
            mock.patch.object(harness, "_nix_lines", side_effect=lambda command: alive.get(command[3], [])),
            mock.patch.object(harness.subprocess, "run", side_effect=run),
        ):
            harness.evict_changed_outputs(self.repo, MODE, FIXTURE, "crane", "build", run_args())

    def seed_records(self) -> None:
        state = harness.store_state_dir(self.repo)
        state.mkdir(parents=True, exist_ok=True)
        harness.derivation_path(self.repo, MODE, FIXTURE, "crane", "build").write_text("/base.drv\n")
        other = {"id": "standard", "path": "benchmarks/fixtures/standard"}
        harness.derivation_path(self.repo, MODE, other, "naersk", "build").write_text("/shared.drv\n")
        harness.protected_path(self.repo, MODE, other, "naersk").write_text("/shared.drv-out\n/kept-out\n")

    def test_eviction_requires_a_seeded_baseline(self) -> None:
        with self.assertRaises(SystemExit):
            harness.evict_changed_outputs(self.repo, MODE, FIXTURE, "crane", "build", run_args())

    def test_only_outputs_outside_every_seeded_baseline_are_deleted(self) -> None:
        self.seed_records()
        deleted: list[str] = []
        self.evict({"/new.drv", "/base.drv", "/shared.drv"}, deleted)
        self.assertEqual(deleted, ["/new.drv-out"])

    def test_unprotected_referrers_are_removed_first(self) -> None:
        self.seed_records()
        deleted: list[str] = []
        self.evict({"/new.drv", "/base.drv"}, deleted, alive={"/new.drv-out": ["/stale-out"]})
        self.assertEqual(deleted, ["/stale-out", "/new.drv-out"])

    def test_protected_referrers_are_never_deleted(self) -> None:
        self.seed_records()
        deleted: list[str] = []
        with self.assertRaises(SystemExit):
            self.evict({"/new.drv", "/base.drv"}, deleted, alive={"/new.drv-out": ["/kept-out"]})
        self.assertNotIn("/kept-out", deleted)


class BaselineRootsTest(TempRepo):
    def test_seeding_roots_every_valid_baseline_output(self) -> None:
        commands: list[list[str]] = []

        def run(command, **_kwargs):
            commands.append(command)
            if command[:3] == ["nix-store", "-q", "--outputs"]:
                return completed("/a-out\n/src.tar.gz\n/never-built\n")
            if command[:2] == ["nix-store", "--check-validity"]:
                return completed("/never-built\n")
            return completed()

        with (
            mock.patch.object(harness, "target_derivations", return_value=["/a.drv"]),
            mock.patch.object(harness, "_closure_derivations", return_value={"/a.drv", "/src.drv"}),
            mock.patch.object(harness.subprocess, "run", side_effect=run),
        ):
            harness.record_baseline_closure(self.repo, MODE, FIXTURE, "crane", ["build"], run_args())
        (root,) = [command for command in commands if command[:2] == ["nix", "build"]]
        self.assertEqual(root[2:4], ["/a-out", "/src.tar.gz"])
        self.assertEqual(root[root.index("--out-link") + 1], str(harness.gc_root_dir(self.repo, MODE, FIXTURE, "crane") / "batch-0"))
        self.assertEqual(
            harness.protected_path(self.repo, MODE, FIXTURE, "crane").read_text().split(), ["/a-out", "/src.tar.gz"]
        )

    def test_runs_start_and_end_without_roots(self) -> None:
        roots = harness.gc_root_dir(self.repo, MODE, FIXTURE, "crane")
        roots.mkdir(parents=True)
        harness.reset_store_state(self.repo)
        self.assertFalse(harness.store_state_dir(self.repo).exists())


class RunBuilderTest(TempRepo):
    SCENARIO = {"id": "no-change"}

    def measure(self, output: str, fetches: set[str] | None = None, **overrides) -> mock.MagicMock:
        with (
            mock.patch.object(harness, "run_logged", return_value=output) as run,
            mock.patch.object(harness, "_fixed_output_derivations", return_value=fetches or set()),
        ):
            harness.run_builder(self.repo, MODE, FIXTURE, "crane", self.SCENARIO, "build", run_args(**overrides))
        return run

    def expect(self, names: list[str]) -> None:
        harness.record_derivations(self.repo, MODE, FIXTURE, "crane", self.SCENARIO, "build", names)

    def test_runs_only_the_builder_command_and_logs_what_it_built(self) -> None:
        self.expect(["app-0.1.0"])
        run = self.measure("building '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app-0.1.0.drv'...\n")
        run.assert_called_once()
        self.assertEqual(run.call_args.args[1], harness.builder_command(self.repo, MODE, FIXTURE, "crane", "build", run_args()))
        log_dir = self.repo / "benchmarks/results/logs"
        self.assertEqual(run.call_args.args[0], log_dir / "equivalent.simple.crane.no-change.build.log")
        self.assertIn("app-0.1.0.drv", (log_dir / "equivalent.simple.crane.no-change.build.built").read_text())

    def test_substitution_fails_the_measurement(self) -> None:
        self.expect([])
        with self.assertRaises(RuntimeError):
            self.measure("copying path '/nix/store/x' from 'https://cache.nixos.org'\n")

    def test_built_derivations_must_match_expectations(self) -> None:
        with self.assertRaises(RuntimeError):
            self.measure("")
        self.expect(["util-0.1.0"])
        with self.assertRaises(RuntimeError):
            self.measure("building '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app-0.1.0.drv'...\n")

    def test_recording_stores_the_built_names(self) -> None:
        self.measure("building '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app-0.1.0.drv'...\n", record_derivations=True)
        self.assertEqual(
            harness.expected_derivations(self.repo, MODE, FIXTURE, "crane", self.SCENARIO, "build"), ["app-0.1.0"]
        )


class FixedOutputExpectationsTest(TempRepo):
    SCENARIO = RunBuilderTest.SCENARIO
    measure = RunBuilderTest.measure
    expect = RunBuilderTest.expect
    FETCH = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-itoa-1.0.9.tar.gz.drv"
    APP = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app-0.1.0.drv"

    def test_fetches_are_left_out_of_the_comparison(self) -> None:
        self.expect(["app-0.1.0"])
        output = f"building '{self.FETCH}'...\nbuilding '{self.APP}'...\n"
        self.measure(output, fetches={self.FETCH})

    def test_fetches_are_left_out_of_recorded_names(self) -> None:
        output = f"building '{self.FETCH}'...\nbuilding '{self.APP}'...\n"
        self.measure(output, fetches={self.FETCH}, record_derivations=True)
        self.assertEqual(
            harness.expected_derivations(self.repo, MODE, FIXTURE, "crane", self.SCENARIO, "build"), ["app-0.1.0"]
        )

    def test_fixed_output_derivations_are_detected_from_their_outputs(self) -> None:
        shown = {
            "derivations": {
                self.APP.rsplit("/", 1)[-1]: {"outputs": {"out": {"path": "aaaa-app-0.1.0"}}},
                self.FETCH.rsplit("/", 1)[-1]: {"outputs": {"out": {"hash": "sha256-x", "method": "flat"}}},
            }
        }
        with mock.patch.object(harness.subprocess, "run", return_value=completed(json.dumps(shown))):
            self.assertEqual(harness._fixed_output_derivations([self.APP, self.FETCH]), {self.FETCH})


class SeedTest(TempRepo):
    def seed(self, builder: str, variants: list[str], needs_codegen: bool, regenerate=None) -> tuple[bool, mock.MagicMock, mock.MagicMock]:
        with (
            mock.patch.object(harness, "restore_for_mode"),
            mock.patch.object(harness, "regenerate_codegen", side_effect=regenerate) as codegen,
            mock.patch.object(harness, "run_logged") as run,
            mock.patch.object(harness, "record_baseline_closure"),
            mock.patch("sys.stderr"),
        ):
            seeded = harness.seed_builder_cache(self.repo, MODE, FIXTURE, builder, variants, needs_codegen, run_args())
        return seeded, run, codegen

    def test_seeds_each_measured_variant_with_the_timed_command(self) -> None:
        seeded, run, _ = self.seed("crane", ["build"], needs_codegen=False)
        self.assertTrue(seeded)
        self.assertEqual(
            [call.args[1] for call in run.call_args_list],
            [harness.builder_command(self.repo, MODE, FIXTURE, "crane", "build", run_args(), substitute=True)],
        )
        self.assertNotIn("substituters", run.call_args.args[1])

    def test_generator_is_warmed_only_for_dependency_scenarios(self) -> None:
        for generated in (self.space, self.snapshot):
            (generated / "crate2nix.Cargo.gen").write_text("same\n")
        _, _, codegen = self.seed("crate2nix", ["build"], needs_codegen=False)
        codegen.assert_not_called()
        seeded, _, codegen = self.seed("crate2nix", ["build", "check"], needs_codegen=True)
        codegen.assert_called_once()
        self.assertTrue(codegen.call_args.kwargs["substitute"])
        self.assertTrue(seeded)

    def test_generator_drift_fails_the_seed(self) -> None:
        (self.snapshot / "crate2nix.Cargo.gen").write_text("committed\n")

        def regenerate(*_args, **_kwargs):
            (self.space / "crate2nix.Cargo.gen").write_text("drifted\n")

        seeded, _, _ = self.seed("crate2nix", ["build"], needs_codegen=True, regenerate=regenerate)
        self.assertFalse(seeded)

    def test_build_failure_fails_the_seed(self) -> None:
        with (
            mock.patch.object(harness, "restore_for_mode"),
            mock.patch.object(harness, "run_logged", side_effect=subprocess.CalledProcessError(1, ["nix"])),
            mock.patch("sys.stderr"),
        ):
            self.assertFalse(harness.seed_builder_cache(self.repo, MODE, FIXTURE, "crane", ["check"], False, run_args()))


class RunMatrixTest(TempRepo):
    SCENARIOS = [
        {"id": "no-change", "mutation": "none", "variants": ["build", "check"]},
        {"id": "registry-dependency", "mutation": "registry-version", "variants": ["build"]},
    ]
    MODES = [{"id": "idiomatic", "path": "m/i"}, MODE]

    def matrix(self, seeded=True, describe=None, hyperfine_fails=False):
        events: list[tuple] = []

        def seed(repo, mode, fixture, builder, variants, needs_codegen, args):
            events.append(("seed", mode["id"], builder, tuple(variants), needs_codegen))
            return seeded

        def hyperfine(command, **_kwargs):
            events.append(("hyperfine", command))
            if hyperfine_fails:
                raise subprocess.CalledProcessError(1, command)
            return completed()

        def describe_logged(repo, mode, fixture, builder, args):
            events.append(("describe", mode["id"], builder))
            return (describe or (lambda *a: {"coverage": {}}))(repo, mode, fixture, builder, args)

        with (
            mock.patch.object(harness, "describe_builder", side_effect=describe_logged),
            mock.patch.object(harness, "seed_builder_cache", side_effect=seed),
            mock.patch.object(harness.subprocess, "run", side_effect=hyperfine),
            mock.patch("sys.stderr"),
        ):
            result = harness._run_matrix(
                self.repo, self.MODES, [FIXTURE], ["crane"], self.SCENARIOS, self.repo / "raw", Path("/h"), run_args()
            )
        return result, events

    def test_every_mode_is_seeded_then_timed_with_hyperfine(self) -> None:
        (failures, exports, declarations), events = self.matrix()
        self.assertEqual(failures, [])
        self.assertEqual([event[0] for event in events], ["seed", "describe", "hyperfine", "hyperfine", "hyperfine"] * 2)
        self.assertEqual(events[0], ("seed", "idiomatic", "crane", ("build", "check"), True))
        self.assertEqual(set(declarations), {"idiomatic", "equivalent"})
        command = events[2][1]
        self.assertEqual(command[0], "hyperfine")
        self.assertEqual(command[command.index("--export-json") + 1], str(self.repo / "raw/idiomatic.simple.crane.no-change.build.json"))
        self.assertIn("/h/prepare.sh idiomatic simple crane no-change build", command[command.index("--prepare") + 1])
        self.assertTrue(command[-1].startswith("/h/measure.sh idiomatic simple crane no-change build"))
        self.assertEqual(len(exports), 6)

    def test_seed_failures_fail_every_cell_without_timing(self) -> None:
        (failures, _, _), events = self.matrix(seeded=False)
        self.assertEqual(len(failures), 6)
        self.assertEqual({event[0] for event in events}, {"seed"})

    def test_declaration_failures_fail_the_builder_cells(self) -> None:
        def describe(*_args):
            raise SystemExit("crane: lib.benchmark names missing checks nope")

        (failures, _, declarations), events = self.matrix(describe=describe)
        self.assertEqual(len(failures), 6)
        self.assertEqual([event[0] for event in events], ["seed", "describe"] * 2)
        self.assertEqual(declarations, {"idiomatic": {}, "equivalent": {}})

    def test_builder_failures_are_reported_not_timed(self) -> None:
        (failures, _, _), _ = self.matrix(hyperfine_fails=True)
        self.assertIn("equivalent.simple.crane.registry-dependency.build", failures)
        self.assertEqual(len(failures), 6)


class CmdRunTest(TempRepo):
    def setUp(self) -> None:
        super().setUp()
        catalog = {
            "modes": [MODE | {"description": "d", "gaps": ["g"]}],
            "fixtures": [FIXTURE],
            "scenarios": [{"id": "no-change", "mutation": "none", "variants": ["build"]}],
        }
        (self.repo / "benchmarks/harness/scenarios.json").write_text(json.dumps(catalog))
        (self.repo / "benchmarks/flakes/crane").mkdir(parents=True)

    def run_cmd(self, matrix) -> mock.MagicMock:
        args = harness.build_parser().parse_args(["run"])
        with (
            mock.patch.object(harness, "find_repo", return_value=self.repo),
            mock.patch.object(harness, "nixpkgs_revision", return_value=NIXPKGS_REV),
            mock.patch.object(harness, "rust_version", return_value="rustc 1.0.0"),
            mock.patch.object(harness, "builder_revisions", return_value={"crane": {"crane": "abc"}}),
            mock.patch.object(harness, "_run_matrix", side_effect=matrix),
            mock.patch.object(harness.report, "main") as report_main,
            mock.patch("sys.stderr"),
        ):
            self.status = harness.cmd_run(args)
        return report_main

    def test_report_covers_only_this_runs_exports_and_records_declarations(self) -> None:
        raw = self.repo / "benchmarks/results/raw"

        def matrix(*_args):
            raw.mkdir(parents=True, exist_ok=True)
            (raw / "stale.json").write_text("{}")
            written = raw / "equivalent.simple.crane.no-change.build.json"
            written.write_text("{}")
            return [], [written, raw / "equivalent.simple.crane.missing.build.json"], {"equivalent": {"crane": {"gaps": []}}}

        report_main = self.run_cmd(matrix)
        argv = report_main.call_args.args[0]
        self.assertEqual(argv[-1], str(raw / "equivalent.simple.crane.no-change.build.json"))
        self.assertNotIn(str(raw / "stale.json"), argv)
        meta = json.loads((self.repo / "benchmarks/results/meta.json").read_text())
        self.assertEqual(meta["declarations"], {"equivalent": {"crane": {"gaps": []}}})
        self.assertEqual(meta["environment"]["mode_gaps"], {"equivalent": ["g"]})
        self.assertEqual(self.status, 0)

    def test_failed_runs_leave_the_report_and_restore_fixtures(self) -> None:
        def matrix(*_args):
            harness.gc_root_dir(self.repo, MODE, FIXTURE, "crane").mkdir(parents=True)
            (self.space / "crates/util/src/lib.rs").write_text("// mutated\n")
            return ["x"], [], {}

        report_main = self.run_cmd(matrix)
        report_main.assert_not_called()
        self.assertEqual(self.status, 1)
        self.assertEqual((self.space / "crates/util/src/lib.rs").read_text(), "// util\n")
        self.assertFalse(harness.store_state_dir(self.repo).exists())
        self.assertFalse(harness.mutation_marker(self.repo, FIXTURE).exists())


class DeclarationTest(unittest.TestCase):
    DECLARATION = {
        "coverage": {"test": ["test"], "clippy": [], "doc": [], "doctest": ["test"]},
        "granularity": "workspace",
        "settings": {},
        "gaps": [],
    }

    def test_accepts_coverage_naming_real_checks(self) -> None:
        harness.validate_declaration("x", self.DECLARATION, {"app", "test"})

    def test_rejects_missing_checks_kinds_and_keys(self) -> None:
        with self.assertRaises(SystemExit):
            harness.validate_declaration("x", self.DECLARATION, {"app"})
        partial = {**self.DECLARATION, "coverage": {"test": []}}
        with self.assertRaises(SystemExit):
            harness.validate_declaration("x", partial, {"app"})
        with self.assertRaises(SystemExit):
            harness.validate_declaration("x", {"coverage": self.DECLARATION["coverage"]}, {"test"})


class BuilderRevisionsTest(TempRepo):
    def test_records_pinned_ecosystem_inputs_and_the_repository_revision(self) -> None:
        lock = {
            "nodes": {
                "root": {"inputs": {"crane": "crane", "nixpkgs": "nixpkgs", "workspace": "workspace"}},
                "crane": {"locked": {"rev": "c" * 40}},
                "nixpkgs": {"locked": {"rev": "n" * 40}},
                "workspace": {"locked": {"type": "path"}},
            }
        }
        for builder in ("crane", "bloomery"):
            (self.repo / "benchmarks/flakes" / builder).mkdir(parents=True)
            (self.repo / "benchmarks/flakes" / builder / "flake.lock").write_text(json.dumps(lock))
        with mock.patch.object(harness.subprocess, "run", return_value=completed("h" * 40 + "\n")):
            revisions = harness.builder_revisions(self.repo, ["bloomery", "crane"])
        self.assertEqual(revisions["crane"], {"crane": "c" * 40})
        self.assertEqual(revisions["bloomery"], {"repository": "h" * 40})


if __name__ == "__main__":
    unittest.main()
