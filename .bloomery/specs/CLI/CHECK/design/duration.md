# Duration budgets

Enable checks.testDuration.enable to enforce fresh measurements. Measure Rust
binary CPU with wait4 on the child PID, summing user and system time across
threads and passes. Keep monotonic binary wall time, libtest case time and
summed Playwright case wall time. Ignore skipped tests. Round up to ms.
Preserve real deadlines and independent static sleep checks.

## Limits

Use rustTestMs (5000), playwrightTestMs (10000) and binaryMs (15000).
Allow four parallel CPU equivalents per binary. Add the larger of regressionMs
(2000) and the integer regressionPercent (50) margin to each unlisted base.
Use the greater of base and reviewed CPU value before adding the CPU margin.
Multiply elapsed ceilings by positive wallMultiplier (3). A reviewed wall
value has ceiling wallMultiplier times that value. Warn on checkMs (180000) with margin. Never scale by load.

## Confirmation

After the parallel batch, select successful binaries marked by the plain Rust runner with only wall
excesses. Veto on any CPU failure across aliases. In stable order run the
same runner serially with only the chosen binary. Preserve the selected integration program mode. Seeded and unmarked binaries receive one attempt.
Use a fresh nonce input per confirmation. Keep both attempts in run logs
only. Require matching case coverage and successful execution. Fail repeated
wall excesses and any CPU excess. Newly high waits are diagnostic. Fail all
remaining excesses after maxReplays (3 per run, zero disables confirmation).
Browser cases and custom timings without binary evidence use one attempt.
Keep numbered findings with source and remediation.

Cache hits remain unmeasured. Enabled write-mode --init-durations uses
--rebuild for cached outputs. Apply confirmation before adopting missing
allowances. Preserve reviewed values until explicit edits. See [decision files](decisions.md).

## Exceptions

Charge recorded individual accepted_ms keys, static slow attributes and tags
and each test covered by a file reason, even without builds or health. Apply
maxExceptionsPerCrate (5) independently per crate and standalone suite.
Report owner, contributors, count and cap. Reject unowned individual keys on full runs. Group Rust cases by crate even
without source exemptions. On partial runs count recorded keys without
discovering extra catalogs. Include source reasons when health analysis or
a slow Rust case requires the source inventory.
Exclude aggregates. Exemptions suppress only individual findings.

For a full selection or one including code health, prepare the duration
inventory in the slow-test job after formatting. If slow tests are unselected,
prepare it from the health report's Rust session when the report is ready.
Share the inventory or its scan error only within the run. Perform the scan
during budget review if required and no job prepared it.

Use one Cargo metadata result and one Rust parse session for both passes of
the slow-test job. Walk each duration target with its own module names and
test scope. Release the syntax trees when the job returns.
