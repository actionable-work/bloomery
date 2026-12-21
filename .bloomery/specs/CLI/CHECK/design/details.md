# Retained runs and seekable details

## Storage and identity

Store execution results in a workspace-scoped user cache outside the repository,
using the platform user-cache location (honoring `XDG_CACHE_HOME` where
applicable). Namespace by canonical workspace root so results from different
workspaces cannot be mixed. Use opaque run IDs, not timestamps as the sole
identity. Retain the selection, system scope, write mode (`write` or
`no-write`), selected check outcomes and the write-mode `format:workspace` outcome,
structured failures, Git revision and working-tree state when available, and
captured logs. Retain complete health measurements
and baseline comparisons as structured run data when selected health analysis
completes; see [health retrieval and export](code-health.md#retained-reports).
Sample revision and working-tree state after formatting completes or fails, so
retained metadata describes the source used by check tasks and any write-mode
formatting edits, including partial edits from a failed formatter. Retain the
configured health-baseline path and whether write mode initialized it.
A missing Git command or unavailable revision/status leaves the corresponding
field null and does not fail the run. Working-tree state includes normal
untracked files. When a selected check fails during batched realization, retain its derivation
store path with the failure record.

Allocate a run before execution. Write an atomic completed manifest after
execution; completed runs are immutable. Concurrent runs have distinct storage.
The default latest run is the latest completed run by completion time, never an
in-progress run. Interrupted runs finalized with partial results are completed
records with interrupted status. Do not silently fall back to an older run when
an explicitly selected run is missing.

Retention is explicit: do not automatically remove logs in the first version.
The user may delete the workspace cache, after which retrieval reports that the
run is unavailable. `check details` may run `nix log` for a retained derivation
path, but never reruns a check or build. Documentation must state that logs can
contain sensitive build output. Use user-private cache permissions and do not
upload logs.

## Failures

Assign short run-local IDs (`f1`, `f2`, ...) after sorting by check ID, diagnostic
code, subject, source location, and a deterministic occurrence tie-breaker.
Blocked/canceled/not_run checks do not produce duplicate root-cause failures.
Static diagnostics are individual failures; Nix failures are normally failed
check attributes. A write-mode formatter failure uses `format:workspace` and
retains its captured command output as the task log. A no-write native treefmt
failure uses its ordinary Nix check ID and retained derivation log. Alias
failures can share a retained log.

`check failures [--run RUN] [--offset N] [--limit N]` enumerates failure records,
not successful checks. Offset is zero-based in the sorted failure list. Default
is offset 0, limit 20; every page also has an 8 KiB byte ceiling. Report totals,
actual range, and next offset. An offset at or beyond the end yields an empty
page with no continuation; negative values and zero limits are usage errors.

`check details FAILURE [--run RUN] [--offset N] [--limit N]` retrieves data without
rerunning checks or builds. The first derivation-log retrieval may invoke
`nix log`; subsequent retrievals reuse its snapshot. Unknown IDs are explicit retrieval
errors. The run defaults to the latest completed run for this workspace.

## Detail stream and seek

Use Nix's internal JSON logger for every batched build, including CI runs
without progress. Retaining activity metadata and encoded builder lines grows
the shared log even for quiet runs. Keep one complete log per batch so display
limits do not discard early activity starts or output needed for later seeks.

For expanded failures and `check details`, name the derivation in the header
and identify a failing dependency. Match type 105 starts by exact derivation
path. Select type 101 result lines from the active build and its descendants
by parent ID in stream order. For a silent build, state that the builder
produced no output before failing. Show the failure message for plan errors.
Never display raw internal JSON.

Without a matching activity, preserve captured messages and resolve the
retained path with `nix log` once. Share the normalized log or unavailability
result in a run-local snapshot. Logs may be disabled, on a remote builder or
in another store. The derivation may not have been built in this run
(substituted, or a dependency failed).

Normalize captured Nix output and any on-demand derivation log into a stable
UTF-8 detail stream with LF separators, replacement for invalid UTF-8, and
terminal/control escape sequences removed. Retain source logs separately if
needed; display only the safe normalized stream.
Split oversized logical lines into bounded display records so seeking can reach
every retained part. Line offsets refer to these display records and remain
stable for the completed run. Snapshot derivation logs atomically under a
cross-process lock so concurrent retrievals resolve each run-local store path
once. Freeze unavailable-log records too; later log availability must not alter
totals or offsets. Shared aliases reuse one snapshot without modifying the
completed manifest. Snapshot cache failures are retrieval errors, not fallback
streams. Do not duplicate an entire shared log per failure.

Details include check ID, outcome, diagnostic code/message, relevant
repository-relative location or failed derivation when available, and a bounded
excerpt. Default page is at most 40 display records and 8 KiB across the whole
serialized response. Explicit `--offset` is zero-based. Without it, choose a
failure-focused excerpt: diagnostic context for static failures and the retained
log tail for unstructured build failures. Return the actual starting offset.

JSON output carries exact paging metadata: zero-based `offset`, nullable `next`,
and total display records. The next offset identifies the first unreturned
record. Human output gives the actual range once, with the run ID where
applicable, and shows a next offset only when more records remain. Do not repeat
the offset and total in a footer or print a `next none` value. An empty page
identifies its requested offset and total without inventing a range. A single
record must fit the byte budget after serialization; split records and truncate
metadata with explicit continuation where necessary. Offsets beyond the end
yield an empty page, not a rerun. Context and metadata must not consume the
budget so completely that paging makes no progress.

`check list`, `check failures`, and `check details` use the same compact human
page shape: one header with the selection or run and actual range, followed by
the requested records. Add `next offset N` only for a continuing page. Health
pages identify the run, show workspace score and comparison, and report the
crate range once before the crate rows.

Example:

```text
bloomery check details f2 --run r42
bloomery check details f2 --run r42 --offset 0 --limit 20
bloomery check details f2 --run r42 --offset 20 --limit 20 --json
```

Retrieval commands exit zero when retrieval succeeds even if the stored check
failed, and exit 2 for invalid requests or unavailable retained data.

## Expanded failures

After a failed text summary and its final metrics, show each failure ID and
check followed by normalized details. Enable this for nonempty `CI` except
`0` and case-insensitive `false`. Respect `--failure-details` and
`--no-failure-details`. Use the same stdout color policy as `details`,
including automatic color on eligible terminals and plain redirected output.
Keep successful and JSON output and exit codes unchanged.

Show the first 20 failures. Keep the newest 400 display records per failure
within 64 KiB of rendered detail text, independent of retrieval page limits.
Positive `checks.failureDetailsLimit`, `checks.failureDetailsLines` and
`checks.failureDetailsBytes` override the defaults. Give `--failure-details-limit`,
`--failure-details-lines` and `--failure-details-bytes` precedence.
For trimmed logs point to `details` from offset zero. For omitted failures
point to `failures` at the first omitted offset. Include the run ID in both.
Show a bounded, normalized retrieval error and retry command for unavailable
details. Stop before retrieving another failure after interruption.
