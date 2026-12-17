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

## Reusing evaluation reads

Read tracing is experimental and disabled by default. Set
`BLOOMERY_TRACE_READS=1` to opt in. On x86_64 Linux with Nix 2.35.x and lazy trees,
Bloomery watches local files with inotify during pure evaluation. A probe with
`nix eval --debug` logged imports and copies but omitted a `builtins.readFile`
input. File watches catch that read. A workspace source cache hit in the
evaluator's debug output vetoes publication. Debug messages alone cannot
establish a complete read set. One-shot file watches
bound repeated opens. Directory watches reject mutations during evaluation.

The private `bloomery/check/reads-v2` cache stores a shared manifest and
per-projection references. Each lookup checks the workspace, system, evaluator
settings, projection, lock graph and contents of opened files. Membership,
modes and symlink targets cover the entire tree, including negative lookups.
Filtered copies include opened sources. Concurrent readers can enlarge the
set. A whole-source read invalidates reuse on any source edit. Keep the
workspace stable throughout a check.

The full catalog record and restricted checks have separate identities.
Batch rows inherit the entire batch trace. An isolated sample can
supply both plan forms, including cutoff inputs. Workspace-baseline
measurements inherit the baseline reads. Marginal keys include the
shared sample identity. Missing store derivations are evaluated again.
`--init-eval-costs` bypasses measurement reuse.

Clean Git trees can read directly from the object database. Leave those to
Nix. For dirty trees, also check HEAD, the index and the set of changed
paths. A new dirty path therefore causes a conservative miss. Watch failures,
queue overflow, unsupported locks and impure settings prevent narrow reuse.
The scan stops at 50,000 entries or 256 MiB. Unsupported evaluators retain
ordinary batch planning and broad evaluation-cost invalidation.

The CLI hashes tracked and staged files once per run, excluding untracked
build output and Jujutsu state from Git flakes. A capability probe warms
ordinary and filtered source copies, then repeats the evaluation under
inotify. Missing source opens disable reuse. Each trace must observe both
`flake.nix` and `flake.lock` and revalidate opened content against the
snapshot. A single warning in the run summary and `check timings` records
unavailable tracing. Repository isolation and catalog budget checks use
separate library and fixture file sets. The documentation checker receives
its registered surfaces, spec tree and link targets.


### Local edit measurements

The dev CLI ran the full selection with `--eval-costs off` and 32 Nix build
jobs. Both files were dirty before warmup. Each trial changed one line,
alternating mode order between files. First build estimates include discovery
by adding elapsed time outside the retained run to the earliest timed check.
Wall times include CLI startup. Values are seconds.

| Edit | Tracing | First build | Wall | Run |
| --- | --- | ---: | ---: | --- |
| Benchmark report shell line in Nix | Off | 19.3 | 20.1 | `r26d-18f1e58dc32eb941-0` |
| Benchmark report shell line in Nix | On | 12.0 | 12.7 | `r3ad-18f1e591a20568a1-0` |
| Basic workspace Rust comment | On | 15.6 | 16.1 | `r592-18f1e594c1c8bd59-0` |
| Basic workspace Rust comment | Off | 10.6 | 11.2 | `r780-18f1e59819cc1879-0` |

The probe passed, but Nix reported workspace source cache hits during warmup
and both traced trials. The CLI discarded all three traces. Neither edit met
the 1–3 second target. Changing host load and a single pair per edit preclude
a speedup claim. Keep tracing opt-in.
