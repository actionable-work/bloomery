# Per-PR benchmark gates

## Acceptance

Run the [quick matrix](../../.bloomery/specs/REPOSITORY/BENCHMARKS/design/quick.md)
and [runner invocation tests](../../.bloomery/specs/CLI/CHECK/design/testing.md#invocation-budgets)
through the default `bloomery check`. Target under roughly two additional
minutes on changed inputs and effectively zero extra work on unrelated PRs
with cached outputs. Verify cache reuse by derivation identity. Track the
cost target during rollout only. Exclude timing gates and native clients. See [Follow-up slices](#follow-up-slices)
for weekly competitor comparisons.

## Implementation order

1. **Isolate inputs (QUICK-006).** Replace the whole-tree `self.outPath`
   passed through `nix/root-checks.nix` with a stable named file set in
   `nix/checks/quick-benchmark.nix`. Preserve the paths read by `graph.nix`
   and the drivers. Pass only the consumed harness data as canonical
   projections. Test unchanged drvPath after a docs edit and changed paths
   after independent library, fixture, driver, scenario and decision edits.
   Keep CLI test sources out of this derivation.

2. **Prepare fixtures (FIXTURES-013–020).** Remove standard's release
   override. Add 30–50 unit tests, integration tests and runnable doctests.
   Exercise the build member from app and give shared and leaf distinct
   util features. Verify the resulting contexts with unification disabled.
   Supply test and feature targets for simple too. Refresh affected locks
   with Bloomery sync during fixture preparation. Keep all mutation locks
   reproducible offline. Generate large under the check's temporary root
   from fixed templates, 50 members and 400 reachable nonmember
   stub dependencies in a layered acyclic graph. Include a pinned registry
   edge for the version edit. Compare two generated trees byte for byte,
   validate reachability and lock consistency and discard generated trees.

3. **Measure (QUICK-001–002, 007–015, 019–020).** Replace the package-only
   mutation selector and simple-only source lookup in `benchmarks/quick/main.rs`.
   Evaluate packages and checks together once per row, reusing the baseline
   per fixture. Batch closure metadata reads and cache classifications by
   drvPath. Disable IFD even for edits. Include a negative IFD probe and
   verify the store realizes no fixture outputs. Check test isolation directly
   against app drvPath. Exercise a real feature change, a no-op, a README
   control, shared units, a script compiler versus its execution and a fetch.
   Compare sorted stable identities in the dedicated `bloomery-quick` namespace
   of `benchmarks/harness/derivations.json`. A same-size swap must fail.
   Preserve timed expectations, which describe realized work on a warm store.

4. **Review budgets (QUICK-003, 016–018).** Replace `budgets.tsv` with
   schema v1 `budgets.json` after two clean evaluations with pinned inputs.
   Pin Nix 2.35.6 and its package set independently of weekly updates.
   Gate only fixture-owned counts. Note improvements above 2%. Inspect differences before accepting values. Exercise ±1 count changes,
   the inclusive 2% evaluator boundary and its next integer, invalid schemas,
   duplicate, obsolete and missing keys. Require identical sets and counts
   including improvements. Keep raw observations out of decisions. Change
   expectations and budgets by review in the causal diff and rerun
   `nix run .#bloomery:dev -- check --check '*:benchmarks:quick'`.

5. **Count runner calls (CLI-CHECK-TESTING-007–008).** Put the invocation
   decisions beside the scripted CLI tests. Record at dispatch before any
   scripted wait. Use a fixed partial selection and a single system to
   exercise discovery and planning. Compare cold, warm, off and mixed
   failure cases. Move one profile before the first build in a negative
   trace and verify only the prefix count changes. Count eval, build, path-info, derivation, flake, log and nix-store. Reject unknown kinds. Test an extra path-info
   and a split batch separately. Use controlled ordering without sleeps
   or recursive check execution.

6. **Test runner fixes independently (CLI-CHECK-EVAL-036–038).** Combine a
   failed plan attribute with a valid over-budget sibling and verify both
   diagnostics survive. Advance a controlled cache clock past 30 days and
   verify abandoned temporary files expire while active writes survive.
   With one job in default local and report modes, verify runs publish one missing
   projection each, never overlap workers and stop requesting work on a
   warm cache.

7. **Enforce measured costs (CLI-CHECK-EVAL-039).** Enforce fresh and cached
   measurements locally. Note missing measurements. Keep explicit report
   warning-only and require full review in CI.

## Follow-up slices

1. **Weekly competitor run (done).** The [weekly workflow](../../.github/workflows/weekly-benchmarks.yml)
   publishes the [full comparison](../../benchmarks/README.md#full-suite) to
   `bench-results`, including nix-cargo-integration and dream2nix.
2. **Evaluation fork-server spike.** Load the flake and nixpkgs once through
   the Nix C API, fork per check and measure deltas. If successful, make
   full enforcement the default. Narrow evaluation cache keys per check.
3. **Graph-aware scheduling.** [Stream realization](CHECK_PARALLELISM.md#streaming-check-builds)
   as plans arrive. Prioritize long chains and reserve a slot for short
   work. Per-check drvPath caching depends on narrower evaluator keys.
4. **Optional per-user Bloomery daemon.** Host the warm evaluator and a
   queue across runs. Prioritize interactive runs, give each run a fair
   share and build shared derivations once. Negotiate the protocol version
   at connection time. Run without root and build through the Nix daemon.
   Fall back to in-process execution with identical verdicts. Keep CI in process.
5. **Remote builders.** Use the same protocol.
6. **Native client benchmarks.** Treat these as a nice-to-have.

## Validation

Use `nix run .#bloomery:dev -- check --no-write --check static:traceability`
for design validation. During implementation split evidence across focused
Nix files and Rust tests with at most five IDs per site and five sites per
ID. The existing quick check already carries five IDs. Run the focused gates
then the full dev check and review any cost summary changes before merging.
