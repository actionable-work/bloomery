---
name: bloomery-checks
description: Use when verifying a Bloomery workspace, diagnosing slow or failed checks or reviewing code health changes.
---

# Verify a change

Run from the directory containing `flake.nix` and `.bloomery/config.toml`.
Use `bloomery check list` to find check IDs. For a focused run, copy an ID or
quote a glob as in `bloomery check --check '*:test'`. Repeat the selector to
include more checks while iterating. Run one full `bloomery check` for each
batch of related changes to catch interactions outside those selectors.
Confirm the final `✓ passed` line in text output. A wrapper can exit
successfully even when the check failed.

Failure logs now appear in CI job output by default. In public CI, use
`bloomery check --no-failure-details` to avoid publishing sensitive logs.
A failed text summary includes details when `CI` is nonempty except for
`0` or `false` (case-insensitive). Use `bloomery check --failure-details`
locally. JSON and exit codes are unchanged.

The first 20 failures each show up to 400 display lines and 64 KiB,
keeping the newest lines. Set positive integers `failureDetailsLimit`,
`failureDetailsLines` and `failureDetailsBytes` under `[checks]` in
`.bloomery/config.toml`. Override them for one run with
`bloomery check --failure-details-limit 10 --failure-details-lines 100`
or `bloomery check --failure-details-bytes 32768`.
Follow truncation hints while the runner still has the retained cache.

Keep sources stable during a run. The default run formats files first.
Use `bloomery check --no-write` to verify without changing project files.

In CI, with redirected stderr or with `TERM=dumb`, `bloomery check` prints
plain progress to stderr at each stage, every 30 seconds and at completion.
Set `BLOOMERY_PROGRESS_INTERVAL` to whole seconds or `0` to silence these lines.
Interactive terminals keep the live status line. `bloomery check --json` suppresses both modes.

The optional `cache` table sets `cache.push` to a client argv. After a pass or
failure, the client receives locally built or unsigned check and dependency
outputs on stdin or, with `cache.paths = "args"`, as arguments. This includes
no-write runs and can include warm runs with zero builds.
Set `BLOOMERY_PUSH=0` to skip uploads or supply a JSON argv array to override
the command. Bloomery excludes outputs signed by trusted cache keys.
Discovery and uploads run in the background with a shared two-minute deadline.
Read the private `logs/cache-push.log` named on stderr for the result. A
passing check does not guarantee delivery. CI teardown can interrupt the worker.

## Reuse runtime checks

For an expensive VM test driven by a server package, set
`passthru.bloomeryCutoff.inputs = [ server ];` on the check. Use this only
for sandboxed checks that depend on package contents and ignore store addresses. With unchanged NAR
hashes and other check inputs, a local pass for this system and check ID counts
as `cached by output`. An already valid check output is a normal store hit.
`bloomery check --no-cutoff` bypasses output comparison for one run and
still allows ordinary Nix reuse.

## Investigate a run

Keep the printed run ID. Substitute it for RUN and use the actual failure ID
in place of f1. Omitting the run selects the latest completed run.

1. Find failure IDs with `bloomery check failures --run RUN`.
2. Read the diagnostic and logs with `bloomery check details f1 --run RUN`.
   Page through longer logs with `bloomery check details f1 --run RUN --offset 0 --limit 40`.
3. Inspect scores and deltas with `bloomery check health --run RUN`.

A passing write-mode health check initializes missing floors at
`checks.codeHealth.baseline`. Compare with existing floors and use
`bloomery check health update --run RUN` to publish reviewed changes.

## Locate the cost

Measure consecutive `bloomery check` runs on unchanged sources inside one
development shell. Separate shell startup and any external queue from the
command. Check the built count before attributing a delay to recompilation.
In `bloomery check timings --run RUN`, `lease:catalog` and `lease:planner`
measure admission waits. Inspect live pressure with `bloomery daemon status`.
`lookup` covers store validity and cutoff lookups. Waits can overlap, so
compare each with elapsed time separately. Static policies still run on hits.

Use `bloomery check timings --run RUN --limit 10` for builds and evaluation,
`bloomery check timings --tests --run RUN` for Rust and Playwright cases or
`bloomery check timings --binaries --run RUN` for Rust binaries and browser
suites. Store hits have no fresh build times. Start with the slowest fresh build,
then inspect its binaries and cases. If cases are fast, look for repeated
startup work. If one case dominates, remove waits, reuse expensive fixtures
and then split independent work as described in `bloomery-testing`. If a
crate still dominates, split it along a responsibility boundary.

Local checks enforce valid fresh and cached evaluation measurements. They
stop unfinished profiles at completion and only note missing measurements. Nonempty `CI` except `0` or `false` (case-insensitive) enforces enabled budgets. Override with
`bloomery check --eval-costs=enforce` to wait and fail on excesses,
`bloomery check --eval-costs=report` for warnings or
`bloomery check --eval-costs=off` to skip profiling.
Initialization always waits for a full refresh.

Templates recommend `checks.testDuration` and `checks.evalCost`. With each
enabled, run `bloomery check --init-durations` and
`bloomery check --init-eval-costs` on each system before changing tests.
The first rebuilds cached selections including Playwright. The second
profiles project checks independently of builds. Commit the reviewed
test-duration-summary.toml and eval-cost-summary.toml under .bloomery.
Only initialization adopts new excesses. Review increases and removals
explicitly. See the Nix checks skill for evaluation findings.

Rust cases have a 5000 ms base and Playwright cases 10000 ms. The binary
wall base is 15000 ms and its CPU budget starts at four times that.
`checks.testDuration.wallMultiplier` defaults to 3. Apply it to the accepted
wall time or, for unlisted subjects, the base plus margin (50 percent or 2000 ms,
whichever is larger). Build duration is advisory. Confirm Rust wall excesses
serially up to `checks.testDuration.maxReplays` (default 3). Review any remaining
excess before recording an exception. Aggregate limits
still apply. Check `bloomery check health` for Rust exception counts
(default maximum five per crate).

## Remove waits and reproduce flakes

Run `bloomery check --check static:slow-tests` with `checks.slowTests`
enabled. Replace literal Rust sleeps and browser timers of at least 1000 ms
by default with a controlled clock or an observable condition. Include
custom helper roots in `checks.slowTests.playwrightRoots`. For real timing
requirements use `#[cfg_attr(any(), bloomery(slow = "Measures timer drift"))]`
or `tag: ['@bloomery:slow Measures timer drift']`. Reserve
`checks.slowTests.exceptions` for exact repository paths with reasons.
Keep requirement links separate.

Use `bloomery check flakes` for local pass/fail evidence across runs of the
same derivation. Hunt separately with
`bloomery check flakes --repeat 8 --check '*:my-crate:test'`. Replay a
reported seed with `bloomery check flakes --repeat 1 --check '*:my-crate:test' --seed 3`.
The seed controls shuffle and thread count. Scheduling can still vary.
Force the failing order in a regression test and fix its cause. Never retry
until green or loosen the assertion.
For routine coverage set `checks.soak` to the number of extra whole-binary
passes after success (default zero). Cache hits skip execution.

In `checks.tests`, set `combineFrom = 4` and `verify = true` to compare combined
and separate programs for crates with at least four integration files. Remove
`verify` after comparison or remove `combineFrom` to disable the workspace
threshold. A crate’s `test.singleProgram` override takes precedence.

Set `checks.tests.separateRuns = true` in Linux sandboxes to share compiled
programs across replay and hunt seeds. Use `test.separateRuns` for one member.

Rust integration binaries run concurrently. If sharing a resource is
unavoidable, `test.parallelIntegrationTests = false;` in `overrides.nix`
serializes binaries in that crate. Cases within a binary can still overlap.
Use `test.timeoutSeconds` for per-binary deadlines (default 900).
Playwright shares one server across files and defaults to one worker per
build core, capped at four. Set `workers = 1;` in playwrightTest when
files share mutable state.

## Trace check policy

Start at `checks` for suite selection. Inspect `checks.crates`,
`checks.packages`, `checks.lockFreshness` and `checks.noDefaultFeatures`
for build coverage. Review dependency findings under
`checks.workspaceDependencies`, `checks.unusedDependencies`, `checks.blastRadius`, `checks.layers`, `checks.buildScriptInputs` (including `checks.buildScriptInputs.allow`), `checks.bans`,
`checks.licenses` (including `checks.licenses.overrides`) and
`checks.vulnerabilities` (including `checks.vulnerabilities.informational`).
Inspect `workspace:yanked` and `checks.yanked` against the last sync snapshot. Run
`bloomery sync --update` first. Review any reported cooldown bypass. Only if
sync cannot move a pin, review an exact `name@version` exception under
`checks.yanked.exceptions`. Set `checks.yanked.exceptions.<selector>` to a
reason string or `{ reason = "Waiting for upstream", until = "2027-01-31" }`.
The optional date includes that UTC day.
Check each exception once per workspace. Remove stale exceptions when a pin
disappears or is no longer yanked. Stale exceptions fail the policy.
Plain `nix flake check` may reuse a cached pass after expiry. Only
`bloomery check` enforces expiry against cached outputs.

For lint and score changes inspect `checks.clippySuppressions`,
`checks.codeHealth` and `checks.codeHealth.weights`. Look up existing
crate allowances in `checks.codeHealth.crateExceptions` by
`checks.codeHealth.crateExceptions.<manifest>`.

## Keep test code out of production

Enable `static:layer-boundaries` and add a `checks.layers.deny` rule.
For a workspace with test helpers under `testing` directories and tools
named `tools_*`, use the following in `.bloomery/config.toml`.

```toml
[checks.layers]
enable = true

[[checks.layers.deny]]
from = ["*"]
except = ["path:**/testing/**", "tools_*"]
to = ["path:**/testing/**"]
message = "Move test helpers to dev-dependencies."
```

New production crates are covered automatically. Exceptions remove sources
only. A production dependency through a tool still counts. By default the
check follows normal and build dependencies transitively, ignoring dev edges.
Run `bloomery check --check static:layer-boundaries`. Warnings identify
unmatched selectors by zero-based rule and list position.
