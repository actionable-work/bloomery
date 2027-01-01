# Code health

## Check integration

`static:code-health` measures first-party Rust source, calculates crate and
workspace scores, and checks configured limits against the existing baseline.
It is opt-in through `checks.codeHealth.enable`, which defaults to `false`, independently of
`specs.enable`, `scanners.rust.enabled`, and the Nix generation toggle
`checks.enable`. It appears once in the catalog, regardless of selected systems.
Normal selectors, formatting, scheduling, cancellation, failure retention, and
exit codes apply. Disabled health contributes no catalog entry or analysis.

Health has no specification prerequisite. In write mode it runs after the
formatter and beside structure and Nix work; a specification failure cannot
suppress it in default mode. In no-write mode it runs alongside the batched
native treefmt and selected Nix checks. Traceability and health share the command-scoped Rust analysis described
in [shared analysis](../../../PARSER/SCANNING/design/health-analysis.md).
Each consumer receives only its requested projections and diagnostics. The
shared service publishes completed file facts without requiring simultaneous
task slots, including with `--jobs 1`.

Inline Clippy suppression policy is a separate static check described in
[Clippy suppressions](clippy-suppressions.md). It does not affect health scores.

The health index summarizes source maintainability and crate modularity.
Production SLOC per crate is a proxy for small compilation units; it does not
measure build times. Existing Clippy checks remain independent gates. Coverage,
compiler diagnostics, unsafe frequency, binary size, and dependency cycles
contribute no score: the index has no compiler, runtime, or artifact inputs and
makes no safety or correctness claim.

## Metrics and score

Metric semantics are owned by the
[Rust analysis contract](../../../PARSER/SCANNING/design/health-analysis.md#metrics).
Every crate reports production SLOC, callable count, per-callable cyclomatic
complexity, maximum nesting, body token count, and exact duplicate token coverage.
Report maxima, counts above configured soft limits, and the contributing source
locations. Empty bodies still constitute callables.

For metric value `x` and its positive soft limit `t`, define
`excess(x,t) = min(1, max(0, (x-t)/t))`. For `F` callables and duplicate fraction
`d`, plus crate production SLOC `s`, the five normalized penalty rates are:

```text
complexityRate = mean(excess(cyclomatic, cyclomaticLimit))
sizeRate       = mean(excess(body_tokens, functionTokensLimit))
nestingRate    = mean(excess(nesting, nestingLimit))
duplicateRate  = min(1, max(0, (d-duplicationFreeRatio)/(1-duplicationFreeRatio)))
crateSizeRate  = excess(s, crateSlocLimit)
```

The effective relative weights are `complexity`, `size`, `nesting`,
`duplication`, and `crateSize`, defaulting to 25, 20, 10, 15, and 30. For their
sum `W`, calculate each deduction as `100 × weight / W × penaltyRate`; the score
is the greater of zero and 100 minus the five deductions. Weight values are
finite numbers from 0 through 100 with at most two decimal places. Any component
may have weight zero, but the effective weights must have a positive sum.
Omitted component keys retain their defaults, so a partial table is valid.
These relative weights apply uniformly to every selected crate; the workspace
score and subscores remain the production-SLOC-weighted means of applicable
crate results. A crate above `crateSlocLimit` incurs a crate-size deduction,
which makes splitting a large crate into smaller crates improve the workspace
score. Score arithmetic uses the exact weight ratios and rounds persisted scores
once to integer hundredths, nearest with ties upward.

An empty callable population has zero mean penalties. A crate with zero
production SLOC has score `null`, status `not_applicable`, and zero aggregate
weight. A nonempty crate with no callables can score 100, with its zero callable
population visible. The workspace score is the SLOC-weighted mean of applicable
crate scores. If total production SLOC is zero, the workspace score is `null`
and health passes as `not_applicable` without requiring a baseline. There is
no separate cross-crate penalty: cross-crate duplicates already contribute to
each affected crate's duplicate fraction.

Use deterministic arithmetic in algorithm version 2 and decision schema version
5. Persist score values
in integer hundredths of a point, round once using nearest with ties upward,
and compare those values for all gates and deltas. Workspace weighting uses
the persisted crate values. Display two decimal places. Retain raw metrics,
soft limits, effective weights, and each weighted penalty in the run report so a score can be
explained and reproduced. Thresholds and relative weights are configurable.

## Policy gates

An applicable crate fails below `minCrateScore`; the applicable workspace fails
below `minWorkspaceScore`. Any crate above its effective `maxCrateSloc` and any
callable above its effective `maxCyclomatic`, `maxFunctionTokens`, or
`maxNesting` fails even when its score passes. A crate exception overrides only
the hard limits it names for the exact workspace-relative `Cargo.toml` path;
omitted limits and all other crates use the global values. An exception path
that does not identify a selected workspace crate is a configuration error.
Equality passes. Record each exceeded limit with its measured value, effective
limit, crate identity, and source span when applicable.

Compare each matching applicable crate and the workspace against the baseline.
A decrease greater than `maxRegression` points fails; improvements and equality
pass. Compare the weighted workspace result directly to its reference. Added crates
have no prior score and must pass absolute gates; removed crates are reported
as removed. Changes to applicability have nullable deltas. Crate identity is
the repository-relative manifest path, with package name as a display field;
renames at the same path retain identity.

Malformed, unsupported, or policy-incompatible baselines fail health with
actionable diagnostics after measurement; they never erase a valid current
report. A missing baseline fails in no-write mode only for applicable health;
a passing write-mode measurement initializes it. Compatibility requires
matching snapshot schema, algorithm version, effective scoring limits and
weights, duplicate window size, and source-selection policy (manifest location
and configured member selection). Absolute score floors,
hard limits, enablement, baseline path, and allowed regression do not change
score comparability. Membership and source changes within the same selection
policy are compared normally.

## Retained reports

Build one report from the owned policy, input digest and crate rows. Move
the nested callable and duplication arrays into each crate row. Validate
baseline compatibility against the policy already in that report and add
comparisons in place. This keeps the number of live copies of each callable
record independent of the number of enclosing tables.

For a large report, encode contiguous groups of crate tables concurrently
using up to eight available job slots during finalization. Assemble groups in
manifest order and publish only the completed report. The bytes, including
escaped strings and null markers, must match the serial encoding.

Every completed measurement retains a report in the ordinary run store,
including when baseline or policy gates fail. The report records schema and
algorithm versions, effective policy, a deterministic input digest, crate
identities and source inventory, raw metrics and penalty breakdowns, current
and baseline scores, deltas, added/removed crates, and policy diagnostics.
The SHA-256 input digest covers manifest discovery inputs, selected source bytes and
paths, and effective health configuration, including crate hard-limit exceptions.
Run metadata holds revision and
working-tree state; the portable snapshot contains no timestamp, absolute
path, run ID, or revision identifier. Unavailable or interrupted measurement
cannot yield a complete report or an exportable baseline.

`bloomery check health [--run RUN] [--offset N] [--limit N] [--json]` reads a
retained report without analysis, formatting, or builds. Default run selection
is the latest completed run; absent health data is an explicit retrieval error
without fallback. Page crate summaries in manifest-path order with offset 0,
limit 20, and an 8 KiB whole-response ceiling. Return workspace score, baseline
score, delta, applicability, actual offset, total, and nullable next offset.
Use the normal bounded-field and continuation rules. Failure locations and
metric contributions remain available through `check details`; full raw
metrics remain in the retained run report. Successful retrieval exits 0 even
if the retained check failed; invalid or unavailable requests exit 2.

The bounded check summary supplies only the run-specific health retrieval
command when a report was retained. It does not announce automatic baseline
refresh or print the baseline path. The command identifies the run, so do not
repeat the health notice or run ID elsewhere in the summary. Health failures
participate in ordinary failure pagination and details; no per-crate success
lines are added to normal output.

## Baseline snapshots

Commit reviewed reference floors at `checks.codeHealth.baseline` (default
`.bloomery/code-health-summary.toml`). Use [decision files](decisions.md).
Store `policy.scoring`, `policy.selection`, algorithm version 2,
`workspace` and a `crates` map by manifest path. Each value in the map
has a `floor` field. It and `workspace` hold scores from 0 to 10000 or `"unscored"` for
inapplicable scopes. Use `"all"` for unrestricted member selection. Apply maxRegression once to those references at
comparison time. Reject invalid ranges and duplicate paths.

Compare before any publication. A complete applicable write-mode health
measurement after successful formatting initializes an absent file only
if all absolute health gates pass. Record baseline_status as initialized.
In no-write mode direct users with missing floors to a write-mode check
or explicit update. Preserve existing files on every ordinary run including
invalid baselines, regressions, improvements and membership changes.
Do not initialize on cancellation, interruption or incomplete measurement.
Report HealthBaselineWriteFailed with exit 1 on failed initialization and
retain the measurement.

Only `bloomery check health update [--run RUN] [--json]` publishes changed
floors from a retained report. For matching scoring and selection policies,
retain each numeric crate and workspace reference when its absolute difference
from the measured score is at most maxRegression. Publish larger changes,
membership changes and applicability transitions. Compare future reports
against the retained references. A crate that improves by up to maxRegression
without publishing that gain can later fall to maxRegression below the kept
reference without triggering a regression. Require a complete, finalized
uninterrupted run with passed format:workspace or passed native treefmt
checks on every selected system in no-write mode. Allow policy and unrelated
check failures.
Reject update with --no-write before reading the run. Verify the retained
input digest against current discovery, source inventory, bytes and effective
configuration using the retained module graph without parsing, formatting
or building. Reject stale input. Require users to resolve invalid files
before replacement. Report path, changed status and scores in bounded output.
Invalid requests exit 2. Stale inputs and write failures exit 1.

## Catalog source contract

Catalog discovery supplies manifest-ordered source descriptions and their
target kinds and paths. Discovery and derivation cutoff calculation are
independent of Rust source analysis. Scanners consume the same source types.
