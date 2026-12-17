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
by canonical workspace root, Nix version, system, projection and check or plan.
For broad invalidation hash Nix sources, flake locks, .bloomery/config.toml, Cargo.lock, bloomery.lock
and all workspace Cargo.toml files. Remove the old workspace evaluation-cache.json
on first use. Publish the total and anchor atomically on completion. Publish each completed
marginal as soon as its anchor is available. Resume only missing projections.
Expire samples after 30 days without use, tracking reuse to daily precision. During expiry remove abandoned sample `.tmp` files older than the same
retention interval. Skip active writers and tolerate concurrent removal.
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
one batch without a preliminary validity query. Run review alongside the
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

## Read manifests

Validate each pure projection against its previous reads before reuse. Include
shared discovery and baseline work, the evaluator and settings, workspace,
system, locked inputs and projection identity. Track opened files including
source copies and filtered trees. Cover negative lookups, directory membership,
file types, executable bits and symlink targets conservatively across the tree.
Reject unknown inputs and incomplete traces. Treat a batch as a shared read
set until an isolated projection supplies a narrower one. Keep plan totals
separate from marginal measurements. Forced refresh bypasses sample reuse.

Enable tracing only with `BLOOMERY_TRACE_READS=1`. Share one snapshot across
systems and profiling. For Git flakes enumerate index entries and their
parents. Require a successful warm source-copy probe and reads of the
flake and lock. Rehash opened files before publication. Report unavailable
tracing once per run and retain the warning in timings. Restrict repository
check sources to their library, fixture and documentation inputs.
