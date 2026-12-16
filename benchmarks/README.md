# Bloomery benchmarks

Run these commands from the repository root.

## Quick comparison

```sh
nix run .#bench-quick -- HEAD
```

Replace HEAD with a Git revision to compare its `lib/` against the working
tree. Both sides use the working tree's pinned Nix inputs and simple fixture.
Choose a revision compatible with that fixture and its lock format. The runner
extracts the baseline into a temporary directory and leaves the checkout alone.

For each of no change, app edit and util edit, the runner warms both sides
then alternates baseline and working tree three times each. Each edit gets a
unique source comment to prevent store hits across samples. Warmups can fetch
dependencies. Measured builds disable substitutes and include evaluation and
building the app. Each column shows median seconds ± median absolute deviation
(MAD). Positive change means slower. Repeat changes comparable to the spread
on a quieter machine before drawing conclusions.

## Offline regression check

```sh
nix run .#bloomery:dev -- check --check 'nix:x86_64-linux:benchmarks:quick'
```

The default x86_64-linux suite evaluates simple, standard, standard with
separate member contexts, and a generated 50-member workspace in an offline
store. Each baseline forces package and check roots together. Seven independent
edits compare their new derivations, compiler units and fixed-output fetches.
Test-only and feature-toggle stay outside the timed catalog.

[Budgets](quick/budgets.json) require exact fixture counts. Thunks and
`allocated_bytes` can grow by up to 2%. The check suggests tightening values
after larger improvements. Nix 2.35.6, nixpkgs and treefmt-nix are
pinned in `nix/checks/quick-benchmark.nix` independently of weekly updates.
Review two clean runs when changing the pin. Inspect the measured values and
`bloomery-quick` sets in [derivations.json](harness/derivations.json) with
the change that caused them. Rerun the command above after review.

The gate pairs production build-tool sources with the workspace metadata
in `quick/tools`. To refresh it, copy those three files to a temporary root
with the six selected crates at their original paths and the simple fixture's
flake and config. Run `bloomery sync` there and copy back the reviewed locks.

To refresh an offline patch, edit a clean fixture, run Bloomery sync and
save the manifest, source and lock changes as a unified diff with a/ and b/
prefixes. The large generator expands each patched simple workspace.

## Results comparability

**2026-12-15** starts a new series for both fixtures. Earlier [results](results/)
use different test workloads. Standard also changes release settings, build
script reachability and dependency features. Keep earlier runs for historical
reference and compare within each series. Refresh the harness baseline before
running the new series.

### Budget history

These are historical measurements. Use budgets.json for the active thresholds.

| Change | Metric | Before | After |
| --- | --- | ---: | ---: |
| Rust test runner | standard.thunks | 950,533 | 1,032,620 |
| Shared build-script runner (C1) | standard.packages | 1,092 | 1,105 |
| Rust artifact staging (C3) | simple.thunks | 884,169 | 965,770 |

Lazy builder-tool evaluation brought simple to 884,883 thunks, down 8.4% from C3. Mutation samples force only package
paths, while the unmodified fixture still measures both graphs.

## Full suite

Use `nix run .#bench -- --help` for the Python harness options and
`nix run .#bench` for the multi-builder suite. See [results](results/).
