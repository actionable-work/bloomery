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

Use a clean x86_64-linux checkout with Nix flakes enabled. Run one builder
or omit the filters to compare all seven on both fixtures.

```sh
timeout 30m nix run .#bench -- --refresh-baseline --fixture simple --builder dream2nix --runs 1 --warmup 0
timeout 30m nix run .#bench -- --fixture simple --builder nix-cargo-integration --scenario no-change --runs 1 --warmup 0
timeout 450m nix run .#bench -- --refresh-baseline --runs 3 --warmup 0
```

Repeat `--builder`, `--fixture` or `--scenario` to select a subset. The default
is ten samples and one warmup per case. Inspect `benchmarks/results/current.md`,
`meta.json`, `raw/` and `logs/`. The report includes only this invocation's
samples. Runs append to `history.json`. Use `nix run .#bench -- --help` for
all options.

The harness temporarily edits each fixture. Run one suite at a time per
checkout. After interruption, rerun without `--refresh-baseline` to restore
the snapshot in `benchmarks/.work`. Refresh only from clean fixtures.
Preparation warms the package and checks, applies source nonces or the
quick gate's reviewed dependency patches, regenerates crate2nix expressions
with the locked generator and warms fixed-output fetches. It deletes changed
outputs from the Nix store, including benchmark dependency archives that
retain a shared vendor tree. Avoid concurrent use of those outputs.
Measured builds disable substitutes and verify `harness/derivations.json`.

Every builder targets the release `app` binary. Setup verifies that it prints
`42` for simple and `bench shared:42 42` for standard. Cargo tests include
doctests. Compare check workloads in the feature matrix before interpreting
timing ratios.

| Builder | Check workload |
| --- | --- |
| Bloomery | Per-crate checks, tests, doctests, Clippy and docs |
| crane | Workspace tests, Clippy and docs |
| crate2nix | App build only, no test suite |
| dream2nix | Workspace tests via buildRustPackage |
| naersk | Workspace tests |
| nix-cargo-integration | Separate member tests using workspace sources |
| rustPlatform | Workspace tests |

## Weekly archive

The [workflow](../.github/workflows/weekly-benchmarks.yml) runs Saturdays
at 05:17 UTC or by manual dispatch on main. Budget roughly 2–6 hours for
126 cases with three samples each, depending on store warmth and runner load.
The harness stops after 450 minutes and the job after eight hours.
Timings have no PR or merge gate.

This quiet slot reduces overlap with `bloomery check`, which shares the
self-hosted runners and their Nix store. Compare the runner name and each
case’s start and end one-minute load averages in `meta.json` before interpreting
a slow week. If a GC or temporary root still blocks deletion after a short
retry, the report lists the case as skipped with a reason. No partial timings
from that case enter the comparison.

On success the job creates or extends the orphan `bench-results` branch.
The branch README links each `YYYY-MM-DD-HHMMSS-RUN_ID-ATTEMPT/current.md` and
`latest.md`. Each directory includes `raw/*.json` and `meta.json`. The metadata
records the series start, fixture set, runner kind, Nix version, Bloomery
HEAD and locked competitors. rustPlatform uses the root nixpkgs revision.
Local uncommitted changes are outside the recorded Git revision.

The workflow saves the new report, metadata and raw results as a 30-day
artifact before publishing. If the push fails, it fetches `bench-results`,
reapplies the run, rebuilds the index and retries once without force.

GitHub cannot scope `contents: write` to one branch. The script only pushes
`bench-results`. The repository ruleset protects the default branch `main`
by requiring all merges to go through the merge queue.

## Reviewed summary I/O

The quick harness measures Nix graphs. To isolate summary I/O, run the
release-mode timing test from the workspace root.

```sh
export CARGO_TARGET_DIR="$HOME/.cache/cargo-target/bloomery"
BLOOMERY_BENCH_SUMMARIES=1 cargo test --release -p bloomery-config summary_round_trip -- --nocapture
```

The table shows median milliseconds over 11 iterations on x86_64 Linux.
Each summary contains the indicated number of entries. Read and write are
in-memory decoding and encoding with the old duplicate-checking JSON reader
and pretty printer or the workspace TOML crate. The combined phase reads all
three files, validates and projects decisions, then compares unchanged data
or edits one value in each and atomically replaces all three. It excludes
Nix, compilation and measurement. Filesystem cache and machine load affect
the numbers.

| Entries | Operation | JSON | TOML |
| ---: | --- | ---: | ---: |
| 300 | Health read / write | 0.043 / 0.010 | 0.178 / 0.063 |
| 300 | Evaluation read / write | 0.139 / 0.029 | 0.320 / 0.117 |
| 300 | Duration read / write | 0.047 / 0.011 | 0.172 / 0.056 |
| 300 | Combined unchanged / published | 0.486 / 0.593 | 0.920 / 1.194 |
| 5,000 | Health read / write | 0.927 / 0.190 | 3.259 / 1.069 |
| 5,000 | Evaluation read / write | 3.025 / 0.615 | 6.032 / 2.046 |
| 5,000 | Duration read / write | 1.039 / 0.223 | 3.209 / 0.957 |
| 5,000 | Combined unchanged / published | 9.140 / 9.687 | 16.039 / 21.416 |

The unchanged phase adds under half a millisecond at 300 entries and about
7 ms at 5,000. The existing `toml` crate handles quoting, duplicate detection
and number spelling directly. These costs leave little benefit to implementing
a specialized parser or constructing a format-preserving `toml_edit` document.

## Concurrent daemon measurements

On an idle Linux machine with Nix
and readable procfs pressure counters, run
`bloomery bench daemon --checks 6 --mode both NEW_DIR`. Choose `native` or
`daemon` to measure just one policy. The output directory must be new.
Another running check or one-minute load above one quarter of the available
logical CPUs blocks startup unless you pass `--force`.

Each process gets a temporary copy of `tests/daemon-bench` with the Nix
template's pinned inputs and a fresh nonce. Each flake combines 32 independent
builders, eight chains of three and one chain of 24. Every builder hashes
128 MiB in eight rounds. Both modes set Nix max-jobs to the available CPU
count. The default wrapped CLI supplies Python 3 and pinned fixture files.
For a raw development binary, provide Python 3 and Git and run inside a
Bloomery checkout. Paired measurements warm shared inputs with an untimed
native run. Native checks run without an admission socket. A private daemon grants
the coordinated batches their actual limits. Shared toolchain inputs can be
warm, so compare repeated runs on a quiet host before drawing conclusions.

The weekly job may skip measurements when a shared runner is busy.
`report.toml` records the Bloomery revision, Nix version, UTC date,
starting load, elapsed seconds by launch order and total wall time,
host CPU utilization excluding idle and iowait, and the percent of elapsed
time with some CPU or I/O pressure. Daemon queue percentiles summarize the
oldest current wait sampled every 250 ms, including idle samples as zero.
Short waits can fall between samples. Inspect sibling logs for individual
checks and admission decisions. Each mode has a 30-minute limit.
