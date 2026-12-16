# Evaluation fork server spike

## Decision

The prototype is kept for reference on the `spike/eval-fork-server` branch and
is not merged. It works, but reading per-state evaluator statistics needs
private C++ fields (`-fno-access-control`), which can break silently on any
Nix update, and its harness is shell and Python rather than Rust.

- Planning keeps the existing batch evaluator, which is already faster than
  per-check evaluation for planning in every measurement below.
- Eval-cost profiling is where a fork server pays off: about 3x less wall
  time and 5–7x less CPU than per-process profiling on this repository.
  Adopting it needs a public statistics entry point in the Nix C API
  (per-`EvalState` counters that can be snapshotted and reset). Propose that
  upstream before building on the prototype.
- Narrower per-check eval cache keys (the read-tracing design at the end of
  this document) do not depend on the fork server and can proceed
  independently.

The paths under `packages/rust/libs/cli/nix/eval-server/` below refer to that
branch.

## Feasibility

The development binary targets the flake's upstream Nix 2.35.6 on
x86_64-linux with the local daemon and already available inputs. A matching
version string alone is insufficient. Another Nix distribution can change
the evaluator layout and threading. Always build and link the same pin.

The C entry points in nix-expr-c, nix-store-c, nix-fetchers-c and nix-flake-c
cover the actual evaluation.

1. Initialize with `nix_libexpr_init`, open the daemon with `nix_store_open`,
   attach flake settings with `nix_flake_settings_add_to_eval_state_builder`
   and call `nix_eval_state_build` in pure mode.
2. Parse with `nix_flake_reference_and_fragment_from_string`, lock with
   `nix_flake_lock` in check mode, then call `nix_locked_flake_get_output_attrs`.
3. Force the set with `nix_value_force`. Probe the CLI's packages and
   legacyPackages prefixes for this system before selecting checks. Omitting
   these lookups shifted over 100,000 function calls into some workers.
   Reject ambiguous prefixes. The parent forces the system check set.
   Nixpkgs evaluation is lazy. Each child can still force shared dependencies.
4. `nix_get_attr_byname` forces the named check and then its drvPath.
   Copy the string with `nix_get_string`. No realization is requested.

There is no C stats getter. In the pin's `src/libexpr/eval.cc`, nrThunks
is file-static, function calls belong to EvalState, and gc.totalBytes
measures process-wide Boehm allocation. The bridge enables Counter before
loading, then uses the internal EvalState wrapper and `printStatistics()`
with an anonymous file per snapshot. It subtracts the shared counters
and reads child user CPU directly. Nix CLI finalization performs a full
collection via `maybePrintStats()`. The bridge skips that collection.

## Fork boundary

A plain fork after load is unsafe. A local probe found an idle daemon
socket and the SQLite fetcher cache with its WAL and shared memory files.
A new store handle alone leaves the old store reachable through EvalState.

* Set GC_MARKERS=1 and call `GC_set_handle_fork(1)` before Nix initializes
  Boehm. Require exactly one task in /proc/self/task after load. A live
  transfer worker or parallel evaluator rules out this path. Boehm hooks
  alone cannot make other libraries safe across a multithreaded fork.
* Release the fetcher cache before forking so later access opens a fresh
  database. Detach the idle remote pool, retain those connections in the
  parent for temporary roots, and reject active connections, a separate
  build store or unexpected non-directory descriptors above stderr.
  A child closes its copies without socket shutdown. Its first store request
  opens its own connection. End children with `_exit`.
* These resets require private C++ fields and `-fno-access-control`.
  The checks are evidence for this particular build and workload. They
  cannot certify arbitrary plugins, fetchers, locks, GC builds or future
  releases. Seek upstream supported cache and pool reset hooks before rollout.

## Reproduction

Run from the repository root in a development shell. The standalone Rust
binary crate reuses bloomery-nix's locked serde_json through rustc. It has
no Cargo target in the default build. Each input line is a complete path
with a literal check name after the system. The final argument bounds
concurrent children from 1 to 32. Results preserve input order.

```sh
export CARGO_TARGET_DIR="$HOME/.cache/cargo-target/bloomery"
src=packages/rust/libs/cli/nix/eval-server
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
timeout 180 "$src/build.sh" "$tmp/server"
printf '%s\n' checks.x86_64-linux.bloomery-nix:check |
  timeout 60 "$tmp/server" path:. x86_64-linux 1
pin=$(timeout 120 nix build --no-link --print-out-paths --impure --expr \
  '(builtins.getFlake ("path:" + toString ./.)).inputs.nixpkgs.legacyPackages.x86_64-linux.nix')
export PATH="$pin/bin:$PATH"
timeout 300 python3 "$src/compare.py" "$tmp/server" 'path:.?dir=tests/basic-workspace' 8 "$tmp/basic"
REPEAT=1 timeout 3600 python3 "$src/compare.py" "$tmp/server" path:. 8 "$tmp/repo"
```

Use the directory query so relative flake inputs can reach the repository
root. For the large benchmark, expand benchmarks/fixtures/simple with
`benchmarks/quick/large.py` as in the quick gate (50 members and 400
synthetic registry packages). Wrap that temporary root with mkFlake, pin
Bloomery to this source and follow its nixpkgs input. Run the same
comparison from that directory.

## Measurements

The test used all x86_64-linux check names from `builtins.attrNames`.
The reference command was the pinned upstream
`nix eval --no-eval-cache --raw 'path:.#checks.x86_64-linux.<name>.drvPath'`
with NIX_SHOW_STATS enabled. Discovery ran outside each timed pass
and served as the subtraction baseline. The harness measured elapsed
monotonic seconds and user plus system CPU seconds of waited processes,
including fork workers and excluding the daemon and the Python controller.

The first pass starts fresh evaluators and the second repeats on warm
filesystem and store state in reverse order. No shared caches were flushed.
Both profiling passes bypass Nix's eval cache to obtain counters. The first
pass is cold only at the process level. Discovery, smoke tests and other
workloads can already have warmed inputs. Eight concurrent evaluations per
method, one sample per order, on a heavily shared machine. These numbers
do not predict production latency.

Bloomery already batches planning. A complete catalog can supply a recorded
plan. For selected checks it applies check-catalog's `src/nix/plan.nix`
once to all names. The batch rows measure that expression with the complete
name list and ordinary CLI cache settings. They exclude output metadata
queries and builds. The single-process-per-check rows model collecting
independent statistics for raw drvPath projections. Bloomery's own
profiling can also force a fixed catalog baseline, so these are isolated
experiments rather than end-to-end check timings.

| Workspace | Method | First wall s | First CPU s | Repeat wall s | Repeat CPU s |
| --- | --- | ---: | ---: | ---: | ---: |
| Repository (471) | CLI per check | 484.20 | 2095.54 | 373.58 | 2547.24 |
| Repository | Fork | 226.65 | 393.15 | 126.79 | 378.67 |
| Repository | Existing batch | 54.07 | 32.38 | 53.46 | 32.15 |
| Large (251) | CLI per check | 81.10 | 489.16 | 63.26 | 431.44 |
| Large | Fork | 35.14 | 150.85 | 30.33 | 141.82 |
| Large | Existing batch | 59.03 | 5.77 | 8.31 | 4.40 |

The batch was measured separately, partly overlapping the repository
repeat. A 1,400 s combined timeout interrupted the repository CLI repeat
after 419 recorded stats files. The table uses its full rerun after the
large benchmark. Shared-machine load changed substantially between passes.
The fork approach saved CPU over separate evaluations. Existing batch
planning used much less CPU than either and should stay in place.

## Correctness and limits

The basic workspace had 32 checks. The comparison tested the prototype
on a fixed working tree before the final documentation and packaging edits.
All paths matched the reference. Both batch runs also agreed for every
repository and large check. The fixture query used path:.?dir=tests/basic-workspace.
The prototype does not parse arbitrary quoted Nix attribute expressions.

| Workspace | Path mismatches | Max thunk or call difference | Max absolute byte difference |
| --- | ---: | ---: | ---: |
| Basic | 0 | 0 | 4,032 |
| Repository | 0 | 0 | 10,656 |
| Large | 0 | 0 | 1,984 |

Require exact thunk and function-call deltas because the forced expressions
are the same. For Boehm total allocation allow 1% or 64 KiB, whichever
is larger. Collector bookkeeping and CLI projection overhead can shift
small numbers of allocation blocks. The floor avoids magnifying this
noise for cheap checks.

CPU parity remains unproven. As a diagnostic, flag deviations over
250 ms plus 25% of the nonnegative CLI difference. The absolute term
allows for baseline noise on small checks, and the percentage allows
for scheduling and final collection on larger ones. This is an exploratory
threshold for this experiment. No basic or large check exceeded it.
On the repository, 255 of 471 exceeded it on the first pass (maximum
3.466 s) and 181 of 471 on repeat. Subtracting one baseline measured
before a long run confounds load drift with work. Do not substitute
these CPU deltas into reviewed budgets.

## Integration criteria

Keep the helper out of default checks. A future planner could send the
selected names in a single request per flake, system and projection.
For planning, resolve paths in workers and preserve independent failures.
For profiling, reproduce the catalog's discovery and fixed tool baseline
before forking. A raw checks-set baseline alone does not implement that
contract. Preserve the separate plan-total measurement, since adding
worker deltas would charge common work multiple times.

Require a matching pinned build, a bounded worker count within the job
budget and a deadline for the entire process group. On unsupported hosts,
load failure, timeout, malformed output, child crash or mismatched
attributes, retry affected projections with the existing per-process
evaluator. Validate complete rows before storing anything. Keep distinct
measurement identities until budget parity is demonstrated.

To narrow cache keys, trace evaluator reads at the source accessor in the
parent and each worker. Inherit the parent read set and union it with the
worker's reads. Record file contents, directory membership, negative
lookups, symlink targets and traversals, path copies and filtered trees.
Normalize store paths back to locked inputs or workspace-relative paths
only where identity is provable. Preserve evaluator version, settings,
system, lock graph and projection identity. Validate the previous dependency
manifest before reuse. Unknown reads, incomplete traces, arbitrary impure
inputs or use of a whole source path require broad invalidation or no
reuse. The prototype collects no read trace and writes no Bloomery cache.
