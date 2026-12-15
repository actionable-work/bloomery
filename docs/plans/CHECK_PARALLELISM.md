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
