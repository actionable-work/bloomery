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

On x86_64-linux the normal check suite evaluates both fixtures in a private
Nix store. It counts thunks for forcing all package and check derivation paths,
and unique transitive derivations in each graph, including toolchains. No
fixture builds or alternative builder flakes are needed. For every incremental
scenario in [the catalog](harness/scenarios.json), it also counts package
derivation paths present after the edit and absent before it on simple.
The two patches in `quick/` include synchronized Cargo and Bloomery locks.
Regenerate them after fixture changes by applying the corresponding harness
mutation to a clean simple fixture, running Bloomery sync, and taking a
unified diff against the original with a/ and b/ prefixes.

[Budgets](quick/budgets.tsv) list sorted metric, measured baseline and allowed
percentage increase. Allow 5% for thunks, 1% for whole graphs and no extra
incremental derivations. Inspect unexpected growth first. For an intentional
change, replace only the affected middle-column values with the measurements
from the failure log, review the diff and rerun the check.

### Budget history

These are historical measurements. Use the TSV for the active thresholds.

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
