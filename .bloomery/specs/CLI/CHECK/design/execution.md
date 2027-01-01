# Selection and parallel execution

## Check catalog

| ID | Responsibility | Prerequisite |
| --- | --- | --- |
| `static:structure` | Configuration, workspace/frontmatter, requirements, design links | specification management and enabled specification checks |
| `static:traceability` | Enabled scanners and relational evidence checks | enabled specification checks and loaded valid requirement model |
| `static:code-health` | Rust analysis, health scores, limits, baseline comparison and initialization | enabled health policy |
| `static:clippy-suppressions` | Inline Clippy suppression policy | enabled suppression policy |
| `static:unused-dependencies` | Unused Cargo dependency policy | enabled unused dependency policy |
| `nix:<system>:<attribute>` | One attribute under `checks.<system>` | Catalog evaluation |

Preserve the existing static validations; these IDs group the existing passes,
not new independent validation semantics. In write mode, `format:workspace` is
a mandatory preflight task, not a catalog entry. The write-mode preflight supersedes the
native `nix:<system>:core:treefmt-check` catalog entry, which is dropped from
write-mode selections. In no-write mode, that entry supplies formatting
validation for each selected system. Static structure is a prerequisite
of traceability. `static:structure` and `static:traceability` exist in the
catalog only when specification management is enabled and
`checks.specifications.enable` is true; otherwise they are absent and cannot
be selected. The shared CLI preflight requires
a root `flake.nix` before any
check operation. Nix catalog discovery is setup and does not depend on
specification validity. In write mode, the formatter gate runs before selected
check tasks; a failure prevents static validation and Nix check realization. In
no-write mode, the native formatter derivation is ordinary Nix check work in
the batched realization, and its failure does not suppress independent checks
in default mode.

`static:code-health` exists when `checks.codeHealth.enable` is true, independently
of specification management and Nix check generation. It has no structure or
traceability prerequisite. Health and traceability share Rust ingestion without
coupling outcomes; see [code health](code-health.md#check-integration).
`static:clippy-suppressions` follows its independent enablement and does not
require specification management or Nix check generation; see
[Clippy suppressions](clippy-suppressions.md#check-integration).
`static:unused-dependencies` likewise follows its own enablement; see
[unused dependencies](unused-dependencies.md#check-integration).

## Check enablement warnings

Each configurable check category has a boolean check-control key in the raw
`.bloomery/config.toml` checks table. Omitted keys have an effective value of
`false`; check loading retains their raw absence so `bloomery check` can emit a
warning-level tracing event for each supported check whose check-control key is
missing. Warnings identify the check and missing key, and recommend
`bloomery config upgrade`, which materializes the key as `true`. An explicitly
configured `false` is intentional: it
produces no warning and remains disabled. Static structure and traceability
checks require both `specs.enable` and `checks.specifications.enable`.
Specification-check warnings are absent when specification management is
disabled and those checks are unavailable.
An explicit `checks.enable = false` suppresses warnings for its Nix check
controls. Explicitly disabling a check group suppresses warnings for checks in
that group. Independently configured CLI checks such as code health, Clippy
suppression policy, and unused dependency policy retain their own warning
behavior.

With no selectors, run every available check: static specification checks when
specification management and `checks.specifications.enable` are enabled,
enabled code health, Clippy suppression, and unused dependency policies, plus
every check attribute
for the host Nix system. Include generated
Rust tests, clippy, documentation, doctests, lock validation, formatter checks,
and integration-flake checks when present in that output. Package checks are
included only when `checks.packages.enable` enables them; an omitted key
leaves them out and
[build](../../BUILD/README.md) materializes production packages instead. Do not
implicitly build packages outside checks
or select other architectures. Every check command requires the shared flake
preflight, including static-only and read-only selections. When specification
management is disabled, a selector naming a static check matches no catalog
entry and is rejected like any other unmatched selector. Code health selectors
remain valid while specification management is disabled.

## Formatting

For each valid write-mode `bloomery check` execution, run the flake's default
formatter once from the workspace root after selection validation and run-store
allocation, but before admitting any selected check. The formatter runs for
full and partial selections, including selections containing only static
checks. In write mode, the formatter gate replaces
`nix:<system>:core:treefmt-check`: drop it from the selection after selector
validation and do not evaluate or realize it. In no-write mode, include
`nix:<system>:core:treefmt-check` for every selected system, even when a
partial selector does not match it. A missing attribute is a catalog setup
error. Realize the check in the normal batched Nix invocation; do not run the
formatter. This native derivation checks the files in its own source set, so
untracked files excluded by that source set are not validated. `check list`,
`check failures`, `check details`, `check timings`, and `check health` require the shared flake
preflight but do not run formatting.

Record the write-mode formatter as `format:workspace`. In no-write mode, retain
the native Nix check under its ordinary `nix:<system>:core:treefmt-check` ID
and capture it with the batched realization output. Write-mode selected check
derivation paths are evaluated after formatting so they use the resulting
workspace; no-write checks use the workspace as found. Keep write-mode
formatter edits in the working tree, including edits made before a formatting
failure; do not roll them back.

A non-zero write-mode formatter exit is a formatter check failure, not an
operational failure. Record `format:workspace` as failed with a
`NixFormatFailed` failure record, mark every selected check `not_run`, and
finalize the run as failed with exit code 1. This preflight failure prevents
check work regardless of `--fail-fast`. A no-write native formatter failure
is an ordinary Nix check failure under its native catalog ID; let independent
checks continue unless `--fail-fast` cancels them. Failure to start Nix or the
formatter, or to retain formatter output, is an operational error with exit code 2; retain the
partial run. User interruption retains the usual interrupted status and exit
code.

## Selection

`--check ID_OR_GLOB` is repeatable; selections form a deduplicated union. Exact
IDs and case-sensitive anchored globs are accepted. The write-mode
`format:workspace` preflight is not a selectable catalog entry. The native
formatter check is selected by its `nix:<system>:core:treefmt-check` ID. Glob
syntax is `*` (zero or more characters) and
`?` (one character), including colons; no bracket or escape syntax. Quote
globs to avoid shell expansion. Every selector must match at least one catalog
entry or the invocation fails before executing checks. In no-write execution,
the native formatter check is added for each selected system even when an
explicit selector does not match it; a direct selector match deduplicates with
this implicit inclusion. In write execution, a selector may match it, but it is
dropped after validation because the formatter gate supersedes it. `check list` shows
native catalog entries and applies selectors without execution-only implicit
inclusions.

Selecting traceability includes its structure prerequisite. Selecting only Nix
must not require loading specifications. `check list` discovers IDs without
executing checks and applies the same selectors. Sort IDs lexicographically and
page with zero-based `--offset` (default 0), positive `--limit` (default 20), and
an 8 KiB serialized response ceiling. Return actual offset, total, and nullable
next offset in both output formats. Report discovery errors rather than
pretending the catalog is complete. List is not a persisted execution run.
Catalog pages preserve complete check IDs. An ID over 4 KiB, or one that cannot
fit alone with metadata within the response ceiling, produces an explicit
operational error at its offset. Never return a non-advancing continuation.

`--system SYSTEM` is repeatable and selects the systems whose Nix catalogs are
included; omitted means the host Nix system. Deduplicate explicit systems. An
explicitly requested missing system is an error, never an implicit skip. Systems
with valid empty check sets are distinct from missing system outputs.

## Scheduler

Share a single lazy lockfile read and decode among blast radius, layer
boundaries and build script input checks. Reuse failures for this task set.
Skip the read when no rule needs it. Release the snapshot after the last
graph task and start each new run from the workspace.

Share one lazy offline Cargo metadata query across Clippy suppressions,
unused dependencies, slow tests and their test inventory. The first consumer
starts the query after formatting. Concurrent consumers wait for that same
result. A failure still produces each policy's own diagnostic. Without a
manifest, the optional test inventory is empty and the policies that require
Cargo still perform their usual discovery. Discard the result with the run.

After the write-mode formatter gate passes, run independent specification
static checks, health, Clippy suppression and unused dependency policies, and
Nix planning concurrently. Launch builds as paths arrive. Start evaluation
review once the complete selection is known.
In no-write mode, the native formatter check shares the batched Nix realization
with selected Nix checks while static checks run concurrently. Admit
traceability as soon as structure passes and a task slot is available, ahead of
queued independent work; do not wait for Nix completion.
The Nix branch is one batched realization task; Nix realizes independent
derivations concurrently within it. All tasks share admission and cancellation.
`--jobs N` is positive, defaults to the available logical CPU count, and has a
minimum of one. Charge one slot for planning through batch completion,
one per active static task and one per isolated profile.
When connected, reuse eligible per-file Rust facts across runs. Always
discover Cargo targets afresh on demand and apply the current policies.
For selected Rust scans reserve two to six file workers if the limit permits,
leaving at least six slots for ordinary tasks when reserving workers.
Use the remaining slots for foreground tasks and evaluation profiles.
After formatting, admit a ready static task alongside planning with two
or more slots. Give profiling the remaining slots as workers retire.
Use the same background schedule for default local and explicit report runs.
With multiple slots in either mode, admit profiling behind foreground tasks only in free slots.
Once all foreground tasks and follow-ups finish, skip queued review and cancel
active profiling. Kill and reap its children, remove temporary statistics and
announce incomplete profiling and identify skipped samples in the summary. With multiple slots never wait for measurements.
The only background wait is bounded to one projection.
With one slot, run enforced review after the batch. In single-slot background
mode, after successful foreground work, use the released slot for one
missing projection if needed. Resume in plan total, anchor, then marginal
order, skipping complete samples. Publish a complete result before retiring
remaining work with the usual incomplete notice. Respect cancellation and
report errors as warnings. The serial formatter preflight,
catalog discovery and Nix daemon builders are outside the limit. Do not override users' Nix
builder configuration to imply a global process bound.

Track each selected check and the write-mode `format:workspace` task as passed,
failed, blocked, canceled, or not_run. Queued/running are intermediate states.
Publish final-outcome transitions during execution to the
[progress aggregator](progress.md#check-metrics); provisional not_run records do
not mark queued work complete. Default execution attempts every
selected check whose prerequisites permit execution; independent work continues
after validation, evaluation, or build failures. A failed static prerequisite
leaves its dependents blocked with a link to the causal failure, not extra
duplicate failure records. A failed Nix dependency marks each selected check
that resolves to it failed. Cached Nix realizations count as passed.

With `--fail-fast`, the first observed failure stops new admission and requests
cancellation of Bloomery-owned running tasks, including the batched realization.
Record queued work as not_run and unfinished started work as canceled. Already
completed outcomes are preserved. Use process ownership to avoid terminating
unrelated Nix clients. Shared daemon or remote builds may continue; do not
promise instantaneous cancellation. The first observed failure can differ with
timing; final presentation order must not depend on completion order.

## Exit and setup failures

| Code | Meaning |
| --- | --- |
| `0` | Formatting validation and every selected check passed |
| `1` | Formatting validation or a selected check failed, or failure prevented completion |
| `2` | Invalid invocation, unavailable required tool, discovery/setup or cache failure |
| `130` | User interruption |

Zero selected checks is a usage error. User interruption requests cancellation
and retains completed results. Capture realization output in run-local logs
rather than streaming it to normal output; resolve per-check failure logs from
their derivation paths. Create the run store before execution; inability to
create it is a setup error. Failure to finalize the store cannot produce exit
code zero. Tool/discovery failures are distinct from an individual check's
evaluation or build failure. Retain partial results when an operational failure
occurs after execution begins. See [Nix orchestration](workspace-check.md) and
[details storage](details.md).

The default full run is the readiness gate. Label any filtered or explicitly
system-selected run with its selection and write mode; successful subsets must
not claim that the default workspace suite passed. A write-mode run succeeds
only when its formatter preflight and every selected check pass. A no-write run
succeeds only when every selected check, including any implicitly selected
native formatter check, passes.

## Build timings

Measure elapsed milliseconds from run allocation with a monotonic clock.
Pair Nix build starts with activity stops or build results even when live
progress is hidden. Retain total_ms and each selected derivation's built flag
in the run manifest only. A measured build contributes started_ms and
duration_ms to every check sharing its derivation, including failed builds.
Store reuse and substitutions have no duration.

Retain `wait_ms` in the run manifest: cumulative milliseconds the run waited,
by kind. `lease:<kind>` is time waiting for a daemon lease (`planner`,
`catalog`, `profiling`, `cutoff` or `build`) and `lookup` is time spent in store
validity and cutoff lookups. Concurrent waits add up, so a total can exceed the
run's duration. `check timings` shows each non-empty kind in human and JSON
output.

`check timings` reads the latest completed run or the specified --run.
Show total wall time and up to --limit built checks (default 20, positive)
by decreasing duration then ascending check ID. JSON contains run, total_ms
and timings entries with check, started_ms and duration_ms. Older manifests
use the recorded timestamp difference and omit unmeasured builds.

## Test timings

Collect Rust test and binary records and Playwright test and suite records
from active Nix build log results. Preserve fractional milliseconds, status,
source, names and tags for each check sharing the measured derivation.
Retain records alongside the manifest. Ignore malformed or oversized records
(over 64 KiB) with one notice per run. Diagnostic gaps do not affect outcomes. Missing required evidence fails
[duration enforcement](duration.md).

The mutually exclusive `check timings --tests` and `--binaries` views use
the same run selection, limit and formats as check timings. Rank individual
tests or binary and suite wall times by descending duration. Include check,
binary or file, test name where applicable, duration_ms and status. Report
the number of unbuilt checks without records. Missing data yields no rows.

## Flake evidence

Compare build outcomes before applying duration and evaluation cost budgets.
Retain the Nix derivation path of each measured build and test results
from failed builds. If a build emitted test results but lacks a closing
activity, measure through failed batch completion. At completion compare actual builds across distinct
retained runs of this workspace on this machine. Match exact derivation
paths, including across check aliases. Compare individual tests by kind,
binary or file, and test name. Only explicit passes and failures count.
A test can alternate even when both builds fail.

Report conflicting outcomes as advisory notices. Keep one witness pair
per derivation and per alternating test in private workspace history
outside the run directories. List evidence with `bloomery check flakes`
in text or JSON, including check, optional test, derivation and the
failed and passed run IDs. History errors leave run status unchanged.

Compare against the 64 most recently published run manifests. Keep the
newest 1024 flake evidence rows across hunts and ordinary runs.

## Seeded test runs

Run `bloomery check flakes --repeat N --check GLOB` to schedule distinct
Rust test derivations together. Each seed selects a shuffle order and
thread count. Report passes, failures and failed seeds per test, retain
hunt evidence separately from identical-input findings in flake history,
and print a single-seed replay command for each failed variant.

Set `checks.soak` to repeat whole test binaries after their ordinary pass
inside the same build. Stop on failure and identify the seed. Zero extra
runs is the default. Unused controls preserve ordinary derivation paths.

## Retained formats

Write manifests, timings, reports, evaluation samples, log snapshots and
flake history as private TOML with a data field. Encode null as a single
tilde and double the first tilde of strings starting with one. Read legacy
JSON when TOML is absent. Preserve immutable historical runs and migrate
mutable history on publication.

## Output cutoff

The check plan carries optional `passthru.bloomeryCutoff.inputs` derivations.
Probe the selected checks' own outputs in bulk. Try substitution of missing
concrete outputs from configured caches before realizing cutoff inputs. When every named output of a
check is known and locally valid, use ordinary admission and final verification
for that check. An output collected before admission needs a build. A missing
output at final verification fails the check. Count only actual cutoff hits as
cached by output.

For remaining checks, including those whose probe failed, realize the declared
packages and read their output NAR hashes.
Hash the recursive derivation graph bottom up, substituting content identities
at declared outputs and normalized identities at intermediate outputs.
Match these outputs and the node's own outputs by their graph-provided
store basenames, including under `/nix/.ro-store/` in VM scripts. Keep
the prefix and trailing text in the key.
Preserve all other inputs and output names. Scope keys by format, system and
check ID. Include every named output, even for nested declarations. Reject
graphs containing an impure or unsandboxed node, including below a boundary.
Share one recursive query and evaluation lease across selected checks.
Validate each check's reachable graph and use only its declared boundaries.
Admit ordinary checks alongside cutoff resolution, including preflight plans.
Query local validity in bulk and root valid outputs directly. Acquire build
leases only for missing inputs. On a partial grant request the remaining
slots while building and start a second build of the same inputs if granted
before completion. Use distinct roots and read hashes together. Retry a failed
shared command per check with separate roots. Remove temporary roots after
batch realization, before final verification.

Store only the 4096 most recently used passing keys in
`<XDG cache>/bloomery/check/<workspace key>/cutoff-v1`. Leave workspace
files untouched. Merge records under an exclusive lock, refreshing hits.
Warn once on corrupt or oversized data, treat it as empty and replace it on
the next record. Retain save warnings with the run. Emit completion progress
for hits before building misses. Encode hits as `passed` with an optional
`cached_by_output` boolean in version 1 run manifests.
Report hits as cached by output and count them as passes. Warn and run on
lookup errors. Bypass reuse with `--no-cutoff` or duration initialization.

## Binary cache uploads

Flush the summary and determine the exit code before discovery.
After a passing or failing check batch, start a separate worker and return
without waiting for discovery or delivery. Give the worker the selected roots
and resolved upload configuration through private input. Keep both out of the
worker command line. Detach terminal streams and the process group. Report
launch failures or the path to the private run log `logs/cache-push.log`
on stderr. The worker discovers paths and runs the optional `cache.push` argv
directly in the workspace. `BLOOMERY_PUSH` replaces argv with a JSON string
array or disables the step with `0`. Send sorted unique locally valid outputs
of batch derivations and recursive dependencies, if marked `ultimate` or unsigned.
Exclude outputs of derivations with the reserved `-bloomery-test-programs` suffix.
Exclude all paths signed by a key in `trusted-public-keys`. Skip empty root
sets silently. Warn on configuration errors with an override.
`cache.paths` selects newline-delimited `stdin` by default or appended
`args`. Send at most 1024 paths per stdin invocation and 128 per args
invocation, in sequence. Skip the client entirely with an informational skip
when no outputs are selected. Share a 120 second deadline across discovery
and batches. After a failing batch attempt the remaining batches, then report
one warning carrying the first failure reason. On interrupt or timeout stop
discovery or kill the client process group.
Discard stdout and drain stderr with a bounded UTF-8 excerpt. Report success,
skip or warning in the upload log without changing check status.

## Repository executable checks

Planning and isolation checks that run the development CLI declare its package as a cutoff. Isolation checks that use only the evaluator omit it. Documentation checks declare the package under validation or the checker they execute.
