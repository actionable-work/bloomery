---
name: bloomery-checks
description: Use when verifying a Bloomery workspace, investigating failed checks or reviewing code health changes.
---

# Verify a change

Run from the directory containing `flake.nix` and `.bloomery/config.toml`.
Use `bloomery check list` to find check IDs. For a focused run, copy an ID or
quote a glob as in `bloomery check --check '*:test'`. Repeat the selector to
include more checks. Finish with `bloomery check`. Cargo tests alone miss
Bloomery's static validation and Nix checks.

Keep sources stable during a run. The default run formats files first.
Use `bloomery check --no-write` to verify without changing project files.

In CI, with redirected stderr or with `TERM=dumb`, `bloomery check` prints
plain progress to stderr at each stage, every 30 seconds and at completion.
Set `BLOOMERY_PROGRESS_INTERVAL` to whole seconds or `0` to silence these lines.
Interactive terminals keep the live status line. `bloomery check --json` suppresses both modes.

## Investigate a run

Keep the printed run ID. Substitute it for RUN and use the actual failure ID
in place of f1. Omitting the run selects the latest completed run.

1. Find failure IDs with `bloomery check failures --run RUN`.
2. Read the diagnostic and logs with `bloomery check details f1 --run RUN`.
   Page through longer logs with `bloomery check details f1 --run RUN --offset 0 --limit 40`.
3. Inspect scores and deltas with `bloomery check health --run RUN`.

A complete selected health measurement in write mode rewrites the baseline
at `checks.codeHealth.baseline` even if checks fail. Review the original
deltas before rerunning. A rerun can compare against the rewritten baseline
and hide a regression. Fix regressions and review the diff. Include the
intended baseline change in the commit when committing the work.
Use `bloomery check health update --run RUN` only to explicitly save a fresh
retained measurement, for example after read-only verification.

## Locate the cost

Use `bloomery check timings --run RUN --limit 10` for builds and evaluation,
`bloomery check timings --tests --run RUN` for Rust and Playwright cases or
`bloomery check timings --binaries --run RUN` for Rust binaries and browser
suites. Store hits have no fresh build times. Look for expensive setup when
the binary is slow but its tests are fast.

Templates recommend `checks.testDuration` and `checks.evalCost`. With each
enabled, run `bloomery check --init-durations` and
`bloomery check --init-eval-costs` on each system before changing tests.
The first rebuilds cached selections including Playwright. The second
profiles project checks independently of builds. Commit the reviewed
test-duration-summary.json and eval-cost-summary.json under .bloomery.
A first write accepts existing excesses per check, including new tests in
that edit. Read-only CI reports them as notices. Reinitializing enforces
existing allowances. See the Nix checks skill for evaluation findings.

Duration limits in milliseconds default to 5000 per Rust test, 15000 per
Rust binary, 10000 per Playwright test and 180000 per build. After adoption,
take the larger of the limit and accepted time. A finding requires exceeding
that reference by more than the larger of 50 percent or 2000 ms. Use
`bloomery check details f1 --run RUN` to compare elapsed time, budget and
allowance. Control time, shrink fixtures, split independent cases and
share setup before recording a justified exception. Aggregate limits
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
For routine coverage set `checks.soak` to the number of extra whole-binary
passes after success (default zero). Cache hits skip execution.

Rust integration binaries run concurrently. In overrides.nix use
`test.parallelIntegrationTests = false;` for shared resources and
`test.timeoutSeconds` for per-binary deadlines (default 900).
Playwright shares one server across files and defaults to one worker per
build core, capped at four. Set `workers = 1;` in playwrightTest when
files share mutable state.

## Trace check policy

Start at `checks` for suite selection. Inspect `checks.crates`,
`checks.packages`, `checks.lockFreshness` and `checks.noDefaultFeatures`
for build coverage. Review dependency findings under
`checks.workspaceDependencies`, `checks.unusedDependencies`, `checks.bans`,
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
