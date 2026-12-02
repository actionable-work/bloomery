# Harness and reporting

## Entry point

The `benchmarks/` directory is its own flake. It exposes the `bench` app
(`nix run ./benchmarks#bench`). The root flake also exposes
`apps.<system>.bench` (`nix run .#bench`) that runs the same harness directly;
it does not reference the benchmarks flake, so the benchmark inputs stay out of
the root flake's closure. Both apps wrap `benchmarks/run.sh`, which drives every
mode, fixture, builder, and scenario using `hyperfine` from the pinned nixpkgs
revision. Running `benchmarks/run.sh` directly remains supported.

`--mode`, `--fixture`, `--builder`, and `--scenario` narrow a run; each is
repeatable and defaults to every entry. Results are labelled
`<mode>.<fixture>.<builder>.<scenario>.<variant>`.

## Baseline snapshot

Each fixture group has one baseline snapshot under `benchmarks/.work`. The
snapshot is the canonical pre-mutation workspace. Whenever the harness modifies
a fixture it writes an unfinished-run marker beside the snapshot, and it clears
the marker after restoring the fixture at the end of a run, including an
aborted one.

A run begins by reconciling every selected fixture with its snapshot:

- a missing snapshot is created from the fixture;
- with the marker present, the fixture holds an interrupted run's mutation,
  which is discarded by restoring the snapshot;
- without the marker, a fixture that differs from its snapshot was edited by
  hand, and the run stops listing the differing files;
- `--refresh-baseline` re-snapshots each selected fixture from its current
  state, and refuses while the marker is present.

## Preparation

Preparation is untimed. Before each timed run the harness:

1. restores the fixture group's baseline workspace and generated inputs;
2. applies the mode's Bloomery config, as described in
   [Comparison modes](modes.md#mode-selection);
3. applies the scenario mutation;
4. regenerates Cargo and Bloomery locks and the current builder's generated Nix;
5. verifies the lock changes; and
6. deletes the outputs of the derivations a mutation introduced, so the timed
   build cannot reuse a cached result.

Each mode, fixture group, and builder's baseline is seeded into the store once
before its scenarios run, so unchanged dependencies stay warm. Seeding runs the
timed run's command for each variant the selected scenarios measure, with
binary-cache substitution allowed so tools missing from the store are fetched
rather than rebuilt from upstream sources,
and codegen builders also run their generator when a selected scenario mutates
dependencies, so preparation never builds it. A
seed that fails to build, generate, or apply the mode config is reported as a
failure for every scenario of that builder, and those scenarios are not timed.

## Lock regeneration

`cargo update --workspace` regenerates `Cargo.lock`, so Cargo keeps every
locked version that still satisfies the mutated manifests and resolves only
what the mutation changed. `bloomery sync` then regenerates `bloomery.lock`. Each scenario
declares its `lock_changes`; preparation compares the regenerated package set
with the baseline lock and fails when any other package was added, removed, or
changed version.

Codegen builders expose `apps.<system>.generate`, built from the generator
input pinned in their lockfile. Preparation runs only the current builder's
generator against the regenerated lock without letting it re-resolve, and a
generator failure fails preparation.
Mutations add a unique nonce to affected sources (or a uniquely named member) so
every mutated derivation is new. Timed runs perform only the build or check
command.

## Hyperfine protocol

Each mode, fixture, builder, scenario, and variant runs as one hyperfine
benchmark. Both scripts take the same positional label parts and the run's
environment options:

```text
hyperfine \
  --prepare 'benchmarks/harness/prepare.sh <mode> <fixture> <builder> <scenario> <variant> <options>' \
  --warmup <n> --runs <n> --style basic --shell none \
  --export-json <label>.json \
  'benchmarks/harness/measure.sh <mode> <fixture> <builder> <scenario> <variant> <options>'
```

`<options>` is `--nixpkgs-rev <rev> --system <system> --max-jobs <n> --cores
<n>`.

The harness selects a fixture group with `--override-input workspace
path:benchmarks/fixtures/<group>` and a mode with `--override-input mode
path:benchmarks/modes/<mode>`. The timed command runs only
`nix build benchmarks/flakes/<builder>#packages.<system>.default` for build
variants or `nix flake check benchmarks/flakes/<builder>` for check variants.
Output links are suppressed with `--no-link`.

## Store state

All modes, fixtures, and scenarios share one warm Nix store. Each
mode/fixture/builder baseline package and checks are seeded once before its scenarios start, so
unchanged dependency artifacts stay cached. Source mutations and added members
produce new derivations; external dependency scenarios delete the outputs of the
derivations absent from every baseline closure seeded in the run. The timed
build therefore recompiles the changed crates and their dependents while reusing
shared artifacts. Fixed-output source fetches are never deleted. Cold-store
measurement is out of scope.

Each seed registers indirect GC roots under `benchmarks/.work/store/gcroots` for
every valid output of its baseline closure, fixed-output sources included, so a
garbage collection during the run cannot remove a warm baseline. A run starts
with no roots and releases them all when it ends.

Eviction deletes an output only after deleting the unrooted outputs that still
reference it, and never deletes a seeded baseline output. An output that stays
alive fails preparation, naming the path.

Timed runs pass `--option substituters ""`, so Nix cannot substitute a cached
result for an evicted output. A timed run whose output reports a substitution
fails.

## Environment

Timed runs fix:

- the target system, narrowed to one platform;
- `--max-jobs` and `--cores`, so parallel widths match across builders; both
  default to the logical core count, matching `max-jobs = auto` with all cores
  per build;
- substituters are disabled and the store is pre-seeded so no substitution
  occurs during timing;
- `--override-input nixpkgs` to the repository revision; and
- locale and timezone, for stable tool output.

## Derivation logging

The harness captures each timed command's output and writes it to
`benchmarks/results/logs/<mode>.<fixture>.<builder>.<scenario>.<variant>.log`. The
derivations Nix reported building are written to the sibling `.built` file and
announced on the console. Preparation output is written to the `.prep.log` file.

## Derivation expectations

`benchmarks/harness/derivations.json` records the derivation names each
mode/fixture/builder/scenario/variant is expected to build. Names are normalised to
stable form: the store hash is dropped and the random `member-add` name becomes
`extra_<nonce>`. Fixed-output fetches are left out, since eviction never
deletes them and whether one builds depends on earlier store state. After each timed run the harness compares the built names
against the recorded expectation and fails on mismatch. `--record-derivations`
rewrites the expectations from a run.

## Report

The harness reads the wall-clock summary of each hyperfine schema 2 export, and
rejects any other export format. It aggregates them into tables with one row per builder and
scenario for each mode and fixture. Each row carries the sample count, mean,
median, standard deviation, minimum, and maximum wall time, plus the ratio of
means to Bloomery for that mode, fixture, and scenario. Results are
written to the files described in [Benchmark results](results.md).

## Outputs

Each run writes one hyperfine export per label to `benchmarks/results/raw` and
renders the report from exactly the exports it wrote, so cells left by earlier
runs never appear under the new run's metadata. A run that exports no results
leaves the report unchanged. Each mode with results gets a report section.

The report header records:

- Bloomery revision and alternative input revisions;
- the nixpkgs revision, the Rust toolchain version evaluated from that
  revision, and the target system;
- the measured modes;
- CPU model, logical and physical core counts, and total memory;
- `--max-jobs` and `--cores`; and
- the preparation steps that ran.

A builder that fails to build or evaluate produces a non-zero harness exit and a
reported failure. It is never reported as a zero or missing measurement.

## Reproducibility

Every input is pinned, preparation is deterministic, and timed runs use no
substituters. The report carries enough metadata to compare runs and to explain
environment differences.