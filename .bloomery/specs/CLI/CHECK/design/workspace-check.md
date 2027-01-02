# Nix orchestration

## Integration direction

The shared CLI preflight requires a root `flake.nix` before every command. See
[CLI command and workspace requirements](../../INTERFACE/design/commands.md#flake-presence-preflight).
After that gate, `bloomery check` owns workspace formatting, static verification,
code health, and test/build orchestration:

```text
bloomery check
├── write mode: catalog/selection setup → format:workspace (default formatter) → static checks alongside (plan → batch and evaluation review)
├── no-write mode: catalog/selection setup → plan with native treefmt check → static checks, batch and evaluation review
└── list/failures/details/health retrieval and update: shared flake gate; no formatting
```

The `mkFlake` integration does not generate a `bloomery:check` output,
irrespective of `.bloomery/` presence. Other generated checks retain their
enable/include-package gates. Unconfigured check categories remain off;
`bloomery config upgrade` recommends enabling them, including release package
checks, unless the user has configured a value. [Build](../../BUILD/README.md)
realizes the production package derivations. Nix check generation does not
depend on the input Bloomery CLI package for specification validation and has no
builder for the recursive check.

`nix flake check` remains independently usable, but no longer certifies static
Bloomery validation. Documentation and CI should present `bloomery check` as
the full testing entry point. Do not invoke `nix flake check` inside the runner.
For externally supplied flakes, exclude an exact legacy `bloomery:check`
attribute with an explicit compact compatibility notice, preventing the known
recursive integration; custom derivations must not invoke the runner themselves.

## Formatting execution

For each valid write-mode `bloomery check` execution, run the flake's default
formatter once from the workspace root, regardless of check selectors or
selected systems, after catalog/selection setup and before evaluating selected
derivation paths or admitting check work. For static-only write selections without health analysis, skip catalog discovery and run `nix fmt`. When the discovered host catalog
records a formatter, realize its recorded derivation and execute its program
directly, so formatting performs no flake evaluation. Otherwise invoke
`nix fmt`. Never forward `--check` to the formatter.

The formatter gate supersedes the native `nix:<system>:core:treefmt-check`
in write mode: after selectors are validated, drop it from the selection, and
never evaluate or realize its derivation. In no-write mode, include the native
check for every selected system, regardless of selectors. A missing attribute
is an operational catalog error before check work begins. Realize it in the
same batched Nix invocation as other selected checks. It retains its ordinary
Nix check ID and uses its configured source set; untracked files omitted by
that source set are not validated. Read-only check subcommands do not run
formatting, but still require the shared flake gate.

Capture write-mode formatter output in a run-local log without forwarding it to
normal output. A non-zero write-mode exit is the `NixFormatFailed` check failure
described in [selection and execution](execution.md#formatting); it prevents
selected checks from starting. A failed no-write native check is an ordinary
Nix check failure and independent work continues unless `--fail-fast` applies.
Failure to start Nix or the formatter, or to retain the log, is operational.
Leave write-mode source edits in place, including partial edits from a failed
formatter. Disable lockfile writes and updates for every Nix operation.

## Catalog evaluation

Keep large projections in hash-pinned local files so pure evaluation measures
the entire selection without placing it in arguments or environment variables.

`bloomery check` reads each selected system's check catalog once per run,
before formatting or planning, to validate selectors. Flake reads use a
[source snapshot](snapshot.md) of the workspace. When the flake exposes
[`bloomeryCatalog.<system>`](../../../NIXLIB/FLAKE/design/output-contract.md#check-catalog),
read it with `nix derivation show` of that flake attribute. Use the distinct cached
`bloomeryStrictCatalog` attribute when the workspace guard is enabled. When Nix reports that the flake does not provide
the attribute, use generic evaluation: `nix eval` of `checks.<system>`
attribute names, `nix fmt` for formatting, and `healthSources.<system>` for
code health. Any other catalog failure is operational. The host system's
catalog also supplies the formatter and health sources.

Planning evaluates derivation paths per system and permission group, after write-mode
formatting or from the workspace as found in no-write mode. When a system's
selection contains every catalog check except the native formatter check and
the flake exposes `bloomeryPlan.<system>`, read that output with
`nix derivation show`. With the guard enabled, read `bloomeryStrictPlan.<system>`
and `bloomeryExemptPlan.<system>` for the respective nonempty groups. Otherwise one `nix eval` per group forces derivation
paths only for selected attributes. Either way, a recorded catalog supplies the
native formatter check's derivation path. Each mode uses that plan as the sole input to
realization; derivation-path evaluation is not repeated per attribute.
Read-only catalog listing reads the catalog without derivation paths.

An attribute that cannot produce a derivation path is recorded as that check's
evaluation failure while the remaining attributes continue to evaluate. A
catalog-wide evaluation failure is an operational error. Do not silently report
an incomplete catalog as a full passing run. Evaluation remaining pure and
lockfile writes being disabled apply to this phase. Catalog evaluation inspects
check names and derivation metadata only; it does not realize check outputs or
run builders. Batched realization is the only phase that builds selected
checks.

Catalog evaluation also resolves the selected derivations' output and
dependency metadata in a single structured query, so substitution and build
activity can be attributed to canonical derivation paths without a query per
check.

Checks elevated from configured sub-flakes are ordinary attributes under
`checks.<system>`, so catalog evaluation discovers them with every other
visible check. An aggregate sub-flake check is one derivation that depends on
every sub-flake check for its system, so batched realization builds it as one
selected check and a failing sub-check fails the aggregate.

## Batched realization

Apply [output cutoff](execution.md#output-cutoff) before admitting eligible checks.
Use the median known estimate for unmeasured checks. Fill the primary
batch with up to 512 ready chains, longest first. Reserve short work when
long and short chains compete. During planning the short slot takes only
chains of one second or less, up to 512 per batch. After planning it admits up to eight shortest
chains first, then fills the batch in descending priority order.
Report worker panics as operational errors.
Reserve canceled outcomes for user interrupts. Internal stops leave unfinished
checks without failure evidence not run. Announce the build phase even for
an empty queue and retain log references only for launched batches.
On cancellation or drop, send TERM to the group before escalating to KILL.
On Linux request termination when the parent dies.

After formatting, query store validity for each batch of streamed derivation paths.
Use one asynchronous probe across both lanes. Admit registered paths in priority
order without waiting for unavailable roots. Retry missing paths and inconclusive
registration queries with backoff. Preserve registration on metadata or
output query failure and report the first admission query failure per run
as `NixAdmissionUnavailable`. Ignore canceled probes. Cancel the probe and release pending work on plan completion. Keep
no-write preflight intact. Deduplicate aliases across pending and active
batches. Rank ready work by the longest known dependency chain using
retained build timings, reviewed test durations and evaluation cost as
a tie breaker. Reserve one parallel slot for short work. Leave dependency
realization to Nix. Launch initial batches immediately. Coalesce subsequent
arrivals for up to 250 ms and flush on planning completion. Cancel owned process groups including descendants.

Realize batches with `nix build --no-link`, passing each evaluated derivation as an output installable
(`<drv>^*`) so no flake attribute is re-evaluated. Nix owns the dependency graph
and deduplicates shared derivations through its store locks. Bloomery submits
each missing derivation once in the initial pass and retains an outcome for each selected check.
Only duration initialization rebuilds selected cached derivations without
fresh timings. Fail a rebuild even if cached outputs remain valid.
For [duration confirmation](duration.md#confirmation) run the existing runner in single-binary mode after the batch.

Default execution passes `--keep-going`, so Nix attempts every derivation whose
prerequisites permit realization, including siblings of a failing derivation.
`--fail-fast` omits `--keep-going` and cancels the invocation when the first
failed derivation is observed, leaving unstarted selected checks not_run.

Resolve each selected check's outcome from per-derivation realization evidence
and observed local validity. Recheck every selected output after realization. Polling informs progress only.
Preserve explicit derivation failures even for valid paths. A check whose derivation outputs are
valid is passed; a check whose outputs are absent is failed, except where
fail-fast left it unstarted. Aliases share the derivation outcome while retaining
individual check records and log references; a shared derivation may be
referenced by several outcomes without duplicating its retained logs.

Keep the status and error evidence of each invocation separate before combining logs.
Treat exit zero as success even with error diagnostics. A nonzero exit is a
transfer failure only when Nix exits by itself, no derivation has an error
block, Nix counts no failed build, the output has at least one error and every
error is a listed one: a download of a named URL that
failed to resolve, connect, receive or finish in time, or ended in HTTP 5xx, and
the notices that disable that cache. Any other or unreadable error is final,
because Nix does not always name the derivation that failed, such as after a
build timeout, or when a cache query aborts it before it lists the failed
roots. Its progress records count failed builds: output that started builds but
holds no readable count proves nothing and is final. A build that was
still running when Nix stopped has no result and runs again, as after any
interrupted check. Run a transfer failure of
an ordinary invocation again with the same arguments, at most twice, keeping its lease; a later clean exit is success,
with a notice naming the earlier cause. Read only the current attempt's output
and retain every attempt under its own heading. Do not retry a determinism
rebuild, a canceled run, or a failure to start Nix or read its log. A derivation
that starts building again or is substituted drops the test timings reported before.
If the retries fail too, finish independent batches unless fail-fast is enabled
and exit operationally even when outputs are valid.
Retain the batch identity, exit status and available errors in a run notice.
Only after an uninterrupted, clean ordinary build and a complete validity query,
announce the retry, keep progress live, retry missing roots once, record their original batch and status in notices,
and verify their outputs again. Preserve the original and retry logs.

Retain the batch invocation output once. Use error blocks for each failed
top-level derivation, each naming its derivation path and, when a builder ran,
its `nix log` command. Segment those blocks by derivation path to seed per-check
failure details; pass/fail never depends on the localized block text. A check
that failed only because a dependency failed retains that causal failed
derivation path from the plan's dependency metadata, so `check details` can
resolve a useful log.

Stream large installable lists over stdin. Bound store queries that require
positional paths and group their outputs within each batch.

Use Nix's CLI directly without an external build scheduler. Use argument-safe
subprocess invocation, not shell interpolation of attribute names or store
paths. Disable lockfile writes/updates, result-link creation, and impure
evaluation during all Nix operations. Report unavailable Nix when a check
execution requires formatting or selected Nix checks.

Honor the user's Nix configuration for stores, substitution, builders, and
parallelism. The batched realization is one Bloomery-owned task and does not
impose a global process bound or terminate unrelated Nix clients.

The [boundary test suite](testing.md) verifies orchestration, subprocess
protocols, and shared catalog expressions through the default check workflow.
Test derivations require no nested Nix invocation or host store access.

The structured realization stream and the post-realization validity result feed
run-scoped [derivation metrics](progress.md#derivation-metrics) and are not
forwarded to terminal output. Coalesce pending paths into batches. A failed check
retains its derivation path, and `check details` resolves that path with
`nix log` on demand.

A failed derivation is a check failure, not necessarily an individual test-case
failure. Preserve individual test names only where reliably available from
structured output. Do not build a heuristic universal test-output parser.

## Aggregate realization

Aggregate realization is owned by the runner: batched derivation-path builds
replace a generated symlink or aggregate check output. The catalog therefore
exposes only real checks, and external flakes without an aggregate output are
realized the same way.

### Local output reuse

Resolve registered hints in bulk from derivation metadata. Check the completed
plan for remaining roots, including no-write preflight and cutoff misses.
Deduplicate paths and use `nix-store --check-validity --print-invalid` with
at most 1024 paths and a 96 KiB path argument budget per process.
Run up to four independent validity queries for a lookup at once, within
the local job limit. A single job issues them serially. Join each group
before proceeding. On failure discard the entire lookup and report the
first error in path order. Cancellation reaches each running query.
Apply the same limits to `nix-store --query --outputs` during planning and
upload discovery. Fill each batch in order, counting each path’s bytes,
terminating NUL and argument pointer. Keep each derivation together with its
expected output count. Send a single oversized argument on its own.
Skip scheduling and build leases only for
nonempty, complete output sets confirmed valid. Keep unknown outputs and
inconclusive queries on the realization path. Preserve push discovery for
hits. Duration initialization bypasses this shortcut. Final verification
queries all outputs again. Retry a collected hit once with a notice on
an otherwise clean run. Require fresh validity after the retry.

### Immutable derivation metadata

A persistent metadata cache needs a trusted store identity, schema and
full derivation path as its key. Limit entries to direct input paths and
complete input-addressed output maps. Omit dynamic and unresolved outputs.
Publish atomically, bound disk use and recover from corrupt entries with
a bulk metadata query. Establish provenance before trusting cached paths
for a pass decision. Always query live registration and output validity.

### Conditions for whole-run reuse

A replay key would need the clean source tree and all imported bytes, locks,
flake revision metadata, host and target systems, normalized options and
selection, CLI and Nix executable identities, evaluator settings, environment,
external tools and the budget comparison base. A tree hash alone cannot
establish equivalence. Flakes can observe revision metadata and impure
inputs. Formatters and static checks can read ignored files and external
state. Exceptions expire and reviewed budgets can change independently.
Require fresh evaluation and policy checks whenever any input is unaccounted
for. A replay design must still run live checks, revalidate every output,
honor forced runs and identify the previous passing run in its notice.
