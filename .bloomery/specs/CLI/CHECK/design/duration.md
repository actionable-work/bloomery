# Test duration budgets

Enable checks.testDuration.enable explicitly (recommended in templates).
Set rustTestMs to 5000 for focused tests, binaryMs to 15000 for parallel
Rust tests sharing setup, playwrightTestMs to 10000 for browser interaction
and checkMs to 180000 for a derivation including compilation. Use positive
millisecond limits. Budget Playwright suites through their derivation.

Commit checks.testDuration.baseline (default .bloomery/test-duration-summary.json).
Adopt with bloomery check --init-durations in write mode with budgets enabled.
Build selected checks and rebuild cached derivations to measure every selected
check, including Rust and Playwright suites. Require complete timing capture
for initialization. Accept Playwright suite totals without a status and
display their status as unknown. Use --no-write in CI.

Record each successfully measured system-qualified check in measured_checks,
even under budget. Treat accepted entries as evidence of prior measurement.
Accept first observations per check in write mode. In read-only mode report
first excesses as notices. A slow test added in the edit that first measures
its check is also grandfathered. Enforce new durations on subsequent builds,
including repeated initialization. Compare only successful fresh builds,
keyed by system-qualified check, kind, binary or file and test name. Preserve
unmeasured entries. Retire an allowance when its measurement meets the limit.
Never raise an accepted time automatically. Read-only runs leave the file intact.

Fail above the larger of limit and accepted time plus the larger of
regressionPercent (50 percent of that reference) and regressionMs (2000).
This tolerates scheduling stalls without requiring a second uncached build
or retaining executables from a temporary build directory.

Apply slow test reasons from Rust attributes, Playwright tags and exact file
exceptions to individual tests. Aggregate limits still apply. Show Rust
exception counts and maxExceptionsPerCrate (default 5) in check health and
fail code health above the cap.

Retain numbered findings with test identity, source when known, elapsed time,
limit and baseline. Recommend controlling time, shrinking fixtures, splitting
independent requirements for parallelism, sharing setup and finally documenting
a slow exception.
