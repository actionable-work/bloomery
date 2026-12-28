# Evaluation budgets

Opt in with checks.evalCost.enable (recommended in templates). By default, enforce every complete local measurement, including cache hits.
Note incomplete coverage without failing unmeasured checks. Keep completed
results when other projections stop. Use full enforcement when CI is
nonempty and differs from 0 and false (case-insensitive). Override either default with
`--eval-costs=enforce|report|off`. Off skips review. Initialization always
blocks for a full enforced refresh of the selection.
Report completed excesses and operational errors as warnings in report mode.
Leave decisions and check outcomes unchanged. Cache only complete samples.
In enforce mode, fail checks over budget and stop admission on review errors.

Budget each
project check at 2000000 thunks and 268435456 allocated bytes. Commit
.bloomery/eval-cost-summary.toml separately from build durations because
evaluation can change without a rebuild. Key allowances by system and check.
Apply configured limits from the first observation, including
in no-write mode. Allow regressionPercent (default 10) only on previously
accepted excesses, independently per metric. Keep allowances until explicit review.
Only --init-eval-costs adopts missing excesses. Preserve existing allowances. Keep no-write runs read-only.

Use the catalog's project additions including overrides. Treat plain flakes
as project checks. Partition raw samples under the user cache at evaluation/v1
by input digest, Nix version, system, projection and check or plan so identical
checkouts at different paths share samples.
Hash relative paths and contents of Nix sources, flake locks, .bloomery/config.toml,
Cargo.lock, bloomery.lock and all workspace Cargo.toml files, skipping tool, cache
and build output directories (.git, .jj, .direnv, .cache, .venv, __pycache__,
.next, .turbo, node_modules, target, result, result-*). Remove the old workspace
evaluation-cache.json on first use. Publish the total and anchor atomically on
completion. Publish each completed marginal as soon as its anchor is available.
When three or more uncached project checks are reviewed without forced
initialization, probe groups against the minimum effective allowance of their
members (reusing the Discovery plan total when it matches) and split only groups
that exceed that ceiling. Resume only missing projections.
Expire samples after 30 days without use, tracking reuse to daily precision. During expiry remove abandoned sample `.tmp` files older than the same
retention interval. Skip active writers and tolerate concurrent removal.

Repeated warm runs can share a completed expiry scan. Record a best-effort
hint beside `evaluation/v1` with the directory modification time, scan
time and next deadline. New entries and replacements change the directory.
Refreshing an entry on read only advances its expiration. Never defer a
scan past the oldest retained file's expiration or more than one day.
Check the clock and directory again on each access. A missing, malformed
or invalidated hint costs a fresh scan. Skip publication for incomplete
scans, including an expired temporary file held by a writer. Hints do
not contain measurements and never replace validation of selected samples.
Check the age of each requested sample before reusing it. A timestamp
restored in place can predate the last sweep without changing its directory.
A stale sample is a miss even while the directory hint is current.

Report corrupt published entries as operational
errors. In enabled write mode --init-eval-costs forces fresh measurements
and repairs malformed entries while preserving valid allowances. Use it after
changes to other imported data.
Store raw costs and plan totals with the run. Follow [decision files](decisions.md). Apply the same
limits, accepted values and percentage margins to fresh and cached samples.
Share identical flake fixtures within a suite to keep evaluation costs within
budget across Nix distributions.

Run uncached plan projections with Nix statistics. Use identical projections
for cache misses and forced refreshes. Subtract discovery plus the catalog's
fixed tool baseline from the same projection adding one selected project
check. Use discovery alone for plain flakes and catalogs without a baseline.
Never force a deselected check for profiling. Clamp negative differences to zero. Shared work
outside that anchor can be charged to multiple checks. Small allocation
differences include evaluator overhead. Measure the selected plan separately.
Rank costs by allocation in check timings. Concurrent scheduling makes diagnostic CPU time noisier.

Follow the [execution scheduler](execution.md). Start
batches for misses after bulk validity checks. Run review alongside the
batch for valid plans. Start the uncached plan total first. Use isolated Nix evaluations
for the total, shared baseline and misses. Fill free job slots as workers finish. In local default and report modes count foreground workers
against a three-slot ceiling so at most two projections compete with the batch. Give each process a separate statistics
file and remove it on every exit. Stop requests and kill and reap profiling
children on cancellation, interruption, fail-fast or operational failure.
Detach blocked pipe readers on cancellation. Skip warnings for plans without
derivations. After ordinary batch failures, retain enforced findings for passing
siblings and preserve attribution for failed checks. In enforce mode, operational
review errors stop admission and cancel the build even without fail-fast.
Apply budget findings to completed outcomes during reduction.
An individual plan attribute failure is an ordinary check failure.
Without fail-fast, profile valid siblings using only successful entries
in the selected projection. Preserve the original failure and all sibling
cost findings in enforce mode.

Measure local profiling overhead against `--eval-costs=off` with equivalent
edits, matched cache state and fixed Nix build concurrency. Verify overlap
from timed outcomes. Target at most 10% overhead across repeated runs.
Respect the caller's Nix builder limits in every mode.

Explain numbered findings with limits, measurements, allowances and ordered
advice to isolate modules, share evaluations, defer assertions to builders,
opt out of default selection and finally accept reviewed excesses.

On `--init-eval-costs`, prune allowances absent from discovered system catalogs. Preserve deselected checks and systems outside discovery.

## Import from derivation

Disable import from derivation during check planning. Report the check
attribute, blocked derivation and innermost Nix source position when available. Evaluate checks with a nonblank
reason in checks.allowIFD in a separate permissive projection. Match
attribute names literally across systems.

Apply the same policy during profiling, hunting and confirmation. Count the
shared baseline once for mixed projections. Keep the strict record for a
complete selection and use annotated projections for older records without
check contexts. Force cutoff inputs inside the owning check context.
Preserve flake settings. Reject a flake that enables import from derivation
before reading outputs, even when permanently trusted. Cache complete
catalogs and plans under policy-specific names. Isolate strict reads from
entries warmed by permissive Nix commands even for the same attribute. Read shared legacy records
uncached under strict policy. Retry a collected record once without caching.
Bypass the evaluation cache for every cost measurement. Report the first
failed build derivation and the last evaluation error. Announce uncached
reads when a flake omits policy-specific outputs. Explain first-violation
reporting. Recommend upgrading only when the shared fallback record fails. Report the blocked
derivation and configuration remedy during discovery. A nonblank reason in
checks.allowWorkspaceIFD permits builds across the workspace because check
names are unavailable until discovery completes.
Announce the disabled workspace guard on every run.
Warn once for each exception absent from every discovered system.
