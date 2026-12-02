# Shared paths, readers, and check constructors for the benchmark story checks.
{
  lib,
  pkgs,
  nixpkgs,
  bloomery,
  root,
  system,
}: let
  benchmarks = root + "/benchmarks";
  fixtures = benchmarks + "/fixtures";
  harness = benchmarks + "/harness";

  read = path: builtins.readFile path;

  bloomeryOutputs = (import (benchmarks + "/flakes/bloomery/flake.nix")).outputs {
    inherit nixpkgs bloomery;
    workspace = {lib.src = fixtures + "/standard";};
    mode = {lib.mode = "idiomatic";};
  };

  # Renders the report from the checked-in sample results once for every report check.
  report =
    pkgs.runCommand "bloomery-benchmarks-sample-report" {
      nativeBuildInputs = [pkgs.python3];
    } ''
      export PYTHONDONTWRITEBYTECODE=1
      mkdir -p "$out/raw"
      cp ${harness}/testdata/meta.json "$out/meta.json"
      cp ${harness}/testdata/*.simple.*.json "$out/raw/"
      python3 ${harness}/report.py --results-dir "$out" --meta "$out/meta.json"
      cp "$out/history.json" "$out/history.once.json"
      python3 ${harness}/report.py --results-dir "$out" --meta "$out/meta.json"
    '';

  success = ''
    mkdir "$out"
    echo "passed" > "$out/success"
  '';
in rec {
  inherit lib system root benchmarks fixtures harness read report;

  simple = fixtures + "/simple";
  standard = fixtures + "/standard";
  modes = benchmarks + "/modes";

  exists = builtins.pathExists;
  has = path: needle: lib.hasInfix needle (read path);
  flakeFor = name: benchmarks + "/flakes/${name}/flake.nix";
  lockFor = name: benchmarks + "/flakes/${name}/flake.lock";
  exposesPackage = name: has (flakeFor name) "packages.\${system} = {default = ";

  builders = ["bloomery" "cargo2nix" "crane" "crate2nix" "naersk" "rustPlatform"];
  codegenBuilders = ["cargo2nix" "crate2nix"];

  catalog = builtins.fromJSON (read (harness + "/scenarios.json"));
  scenarioIds = map (scenario: scenario.id) catalog.scenarios;
  modeIds = map (mode: mode.id) catalog.modes;
  scenario = id: lib.findFirst (candidate: candidate.id == id) {variants = [];} catalog.scenarios;
  derivations = builtins.fromJSON (read (harness + "/derivations.json"));

  # Bloomery evaluates only on the measured system; elsewhere its checks are vacuous.
  measuredSystem = system == "x86_64-linux";
  bloomeryPackages = bloomeryOutputs.packages.${system} or {};
  bloomeryChecks = bloomeryOutputs.checks.${system} or {};
  bloomeryDeclaration = bloomeryOutputs.lib.benchmark;

  # Evaluates named assertions; the check fails to build, naming the false ones,
  # so one broken story never aborts evaluation of the others.
  # Named harness unit-test classes in `tests` run in the same check.
  contract = {
    name,
    passthru,
    assertions,
    tests ? [],
  }: let
    failed = map (assertion: assertion.name) (builtins.filter (assertion: !assertion.ok) assertions);
  in
    pkgs.runCommand "bloomery-benchmarks-${name}" {
      inherit passthru;
      nativeBuildInputs = [pkgs.python3];
      failed = lib.concatStringsSep "\n" failed;
    } (
      if failed == []
      then ''
        ${runTests tests}
        ${success}
      ''
      else ''
        echo "benchmark ${name} contract failed:" >&2
        printf '  %s\n' "$failed" >&2
        exit 1
      ''
    );

  # Shell lines running the named test classes of the harness unit-test module.
  runTests = tests:
    lib.optionalString (tests != []) ''
      (
        export PYTHONDONTWRITEBYTECODE=1
        cd ${harness}
        python3 -m unittest ${lib.concatMapStringsSep " " (test: "test_harness.${test}") tests}
      )
    '';

  # Runs the named test classes of the harness unit-test module.
  unitTests = {
    name,
    passthru,
    tests,
  }:
    pkgs.runCommand "bloomery-benchmarks-${name}" {
      inherit passthru;
      nativeBuildInputs = [pkgs.python3];
    } ''
      ${runTests tests}
      ${success}
    '';

  # Runs a shell script against the rendered sample report in $report.
  reportCheck = {
    name,
    passthru,
    script,
    tests ? [],
  }:
    pkgs.runCommand "bloomery-benchmarks-${name}" {
      inherit passthru;
      nativeBuildInputs = [pkgs.python3];
      inherit report;
    } ''
      set -euo pipefail
      ${script}
      ${runTests tests}
      ${success}
    '';
}
