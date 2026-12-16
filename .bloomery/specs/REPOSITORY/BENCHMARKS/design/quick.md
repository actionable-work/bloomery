# Quick benchmarks

## Inputs and isolation

Run `benchmarks:quick` in the default x86_64-linux check suite. Give the
derivation a stable source root containing production files from `lib/`, the consumed benchmark
fixtures and `benchmarks/quick/`. Include the scenario catalog and quick
expectations from the harness, the check recipe and pinned tools. Exclude
unrelated repository content and the enclosing flake store path from the
derivation identity. Gate [runner calls](../../../CLI/CHECK/design/testing.md#invocation-budgets)
in the default CLI tests independently.

Use an empty isolated offline store with `allow-import-from-derivation=false`
for every evaluation. Instantiate derivations and inspect their metadata
without realizing fixture outputs or fetching sources. Fail on missing
statistics, unexpected imports from derivations or incomplete graphs.

## Matrix

Measure simple, standard, standard-members (`build.unify = false`) and the
[generated large workspace](fixtures.md#large-workspace). Run configurations as independent derivations. Share one evaluator across
edited rows within each configuration. Compare the merged matrix against
all decisions. For each baseline
force both graph roots in one strict evaluation. Record `nrThunks` and
`gc.totalBytes` from that evaluation. Pin Nix 2.35.6, nixpkgs and treefmt-nix independently of the root flake lock.
Use fixed-length private store and fixture paths. Evaluate production tool
sources with the dedicated manifest and locks under `benchmarks/quick/tools`.
Exclude root Rust locks, unrelated crates and test directories.
Review pin changes together with fresh budgets. Count distinct fixture-owned derivation paths in
each of the package and check closures separately.

Start each row from the same pristine fixture. Evaluate both graphs for
every row, including member addition. Keep this matrix independent of
timed variant selection. Keep test-only and feature-toggle out of the timed catalog for the [weekly competitor follow-up](../../../../../docs/plans/BENCHMARK_GATES.md#follow-up-slices).

| Row | Edit and invariant |
| --- | --- |
| no-change | Repeat the baseline with empty deltas |
| member-source | Edit app source |
| member-dependency-source | Edit util source |
| registry-dependency | Switch the pinned registry version and matching lock data |
| member-add | Add a fixed member and wire it into app with matching locks |
| test-only | Edit only an integration test, changing its check while preserving the app binary drvPath |
| feature-toggle | Toggle one declared util feature for a consumer and require a changed compile unit |

Use fixed source nonces and fixture-specific targets and lock data. Require
a nonempty delta in at least one graph for every real edit. Additionally
require a README-only edit to preserve the entire simple package closure.

## Rebuild identities

Subtract baseline paths from edited paths within each graph before any
normalization. Exclude nixpkgs infrastructure including bootstrap and stdenv. Count each new fixture path once, including shared dependencies.
Count fixed-output fetches by output hash metadata in each baseline and
delta. Model rustc calls by counting compile-unit derivations in each delta,
including test compilation and build-script compilation. Exclude script
execution, test runners, fetches and wrappers from the compiler count.

Compare the full delta with the fixture's `bloomery-quick` entry in
`benchmarks/harness/derivations.json`, keyed by scenario and build or check.
Keep timed builder observations separate. Use stable names without store
hashes, normalize the added member to `extra_<nonce>`, and distinguish
collisions by package, target, role and feature context. Reject ambiguous
identities. Include fetches. Require explicit empty sets and fail on missing,
duplicate or stale entries. Report missing and unexpected identities even
when counts agree.

## Decisions

Use ASCII letters, digits, underscores and hyphens in nonempty benchmark key components. Reserve dots for separators.
Use unique keys and deterministic two-space JSON with a final newline as the
canonical encoding for `benchmarks/quick/budgets.json`. Schema version 1
contains `schema_version` and an `accepted` map keyed by system, fixture,
scenario, graph and metric joined with dots. Use `baseline` for the unedited
projection and `combined` for evaluator metrics. Require exactly one
nonnegative integer per measured key. Reject missing or extra keys.

Require exact equality for all derivation counts. For thunks and allocated
bytes (`allocated_bytes`) allow at most the accepted value plus 2% rounded down. Suggest tightening a baseline when the cost drops by more than 2%. Report each
mismatch with key, observation, decision, tolerance and rerun instructions.
Keep measurements in check output. Checks never write decisions. Review
intentional changes to counts, evaluator budgets and expected sets in the
same diff as their cause.

## Manual comparison

The manual runner warms the simple fixture and alternates baseline and working
tree builds. Each source edit forces fresh work on each side. The report pairs
relative median changes with median absolute deviations. Timing never gates CI.
