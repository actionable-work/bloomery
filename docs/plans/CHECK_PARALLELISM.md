# Check parallelism

1. Reserve a worker for planning and realization alongside the static queue.
   Keep formatter failure as a gate and preserve no-write preflight.
   Use final validity and Nix activity for reuse metrics.
2. Fork review beside the batch. Join before reducing budget findings.
   Give idle job slots to isolated profiles. Test admission with a recording backend and rendezvous.
3. Publish raw samples individually under the user cache so concurrent
   selections cannot overwrite each other. Reapply workspace policy on hits.
   Keep the whole source hash. Nix can import arbitrary expressions and
   change thunk counts without changing a derivation. No cheap dependency
   projection identifies every affected check.
4. Queue the total first in the pool. Planning can read cached records, include
   formatter metadata or evaluate a different selection projection. Its
   statistics cannot supply a comparable uncached discovery total.

## Streaming check builds

After the formatter succeeds, the planner emits selected derivation paths
through Nix traces. Only recorded plans need verbose traces so ordinary
flake consumers can evaluate the record quietly. The build queue ignores
nested plan records and defers cutoff candidates until lookup completes.
A cached plan or a flake without streaming support supplies the complete
record in one step. No-write runs finish preflight before building.

One scheduler task manages at most two concurrent Nix build commands.
With one job it admits batches serially. Launch initial work immediately.
While planning continues, group bursts for up to 250 ms after each launch.
Flush on planning completion. Each command takes up to 512 distinct
derivations. Nix schedules their inputs and controls builder
concurrency. Aliases share one admission and retain individual outcomes.

For each check, use its latest timed build in the eight most recent
retained runs, falling back to the largest reviewed test duration. Break
ties by reviewed evaluator thunks and allocated bytes. As dependency
metadata becomes available, add the longest known selected input chain
to each estimate. The first slot takes the highest scores and the second
takes up to eight chains estimated at one second or less. After planning, fill the rest
of that batch in descending priority order. Unmeasured
checks use the median known estimate, or zero without history. Each slot
can use the full Nix job limit, up to twice that limit in parallel.

Treat polling as progress only. Recheck every selected output at the end
because garbage collection can remove a previously valid path. Cancel
each owned Nix process group so descendants cannot keep pipes open.

## Comparing report overhead

Use the same Nix executable, store and build concurrency throughout a
comparison. Bloomery's `--jobs` limits its workers. Nix's `max-jobs` controls
local builds within the batch. Record the effective setting inside the shell
and pin it for both modes in the benchmark environment only.

```sh
jobs=$(nix develop . --command nix config show max-jobs) || exit 1
export NIX_CONFIG="${NIX_CONFIG-}
max-jobs = $jobs"
```

Verify the value on both revisions. Use a fresh, equivalent source edit
per mode so the second run cannot reuse the first build. Alternate mode
order across repeats. Record load during each run, profiling launches and
the delay from batch launch to the first timed build. Separate fully cached
profiles from fully cached build outputs.

Check actual concurrency in the retained manifest. For each timed outcome
count a start at `started_ms` and a finish at `started_ms + duration_ms`.
Process finishes first at equal times. A peak of one across independent
builds indicates serial execution even on an idle host. Compare like
concurrency before attributing a wall-time change to profiling.

## Unused dependency compilation

The original comparison of ceda454c and 6bbb9948 used warmed dependencies,
fresh outputs and alternating order on a busy 32-CPU host. For 22 metadata
units the pool won all 48 pairs at Nix build core settings of 1, 3 and 12.
Median wall time fell 65–72% with similar CPU time and higher peak memory.

We dropped the integration compiler changes. Separate test programs already
compile in parallel. At 12 build cores the adaptive pool lost 31 of 32
pairs across the 7- and 20-program cases. Three-core results were mixed.
The one-core gains used more than one compiler. These measurements excluded
test execution. The runner and daemon scheduling stay unchanged.

The analysis pool has its own executable so changing it leaves unrelated
builders cached. A repeat against ceda454c used the same 22-unit workload
and eight alternating pairs per setting. Each row gives serial and pooled
medians, with peak RSS sampled across the process tree.

| Nix build cores | Wall seconds | CPU seconds | Peak MiB | Pool wins |
| --- | --- | --- | --- | --- |
| 1 | 0.994 → 0.240 | 0.851 → 0.762 | 94 → 476 | 8/8 |
| 3 | 0.927 → 0.183 | 0.821 → 0.686 | 94 → 504 | 8/8 |
| 12 | 0.965 → 0.458 | 0.869 → 0.850 | 94 → 265 | 8/8 |

Median one-minute load was around 78. These are isolated analysis timings.
The pool uses Rust's available parallelism independently of NIX_BUILD_CORES.
Restrict the builder's CPU affinity to limit its concurrency.

Linux memory and CPU readings may describe the host even inside a container.
Pools sharing one executable output reserve 1536 MiB per locked slot with
512 MiB headroom. This estimate cannot guarantee a memory ceiling. Each
derivation starts one worker even without locks or readings. Falling memory
blocks growth while existing workers finish. Different tool outputs have
separate reservations.
