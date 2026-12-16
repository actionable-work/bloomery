# Duration budgets and reviewed summaries

## Measurement and confirmation

Follow the [duration rules](../../.bloomery/specs/CLI/CHECK/design/duration.md).
Use nonblocking wait4 in the runner deadline loop. A fixed four-way CPU
allowance tracks binaryMs and accommodates parallel harness work without
making gates depend on host core count. Keep libtest and browser timing
unchanged. A default Rust case passes through 22500 ms. An accepted 8000 ms
case passes through 24000. Binary CPU defaults to 60000 plus 30000 margin.

The check runner drains its parallel phase before serial confirmation. Group
by derivation, kind and binary so aliases share the three-slot run budget.
Use the existing test builder with a nonce and single-binary selector via
overrideAttrs. This can recompile the target. No split compilation graph or
new catalog targets. Disable substitutes for confirmation and keep evidence
in logs only. A unique input prevents reuse of the disposable Nix output.
Validate exit, CPU and case multiset before clearing any original finding.
Keep the first ranking and retain confirmation rows separately. Fail closed
on missing evidence, cancellation or exhausted slots. Never retry a real
failure. Browser wall excesses stand on the first measurement.

A successful output can hide a previous budget failure on the next ordinary
cached run. This remains possible. Initialization warms missing outputs and
uses --rebuild to force selected cached work. Only explicit --init-durations
and --init-eval-costs can adopt missing allowances. Neither raises or removes
existing entries. Static exception counting still runs on cache hits.

## Decisions and rollout

Use [decision files](../../.bloomery/specs/CLI/CHECK/design/decisions.md).
Preserve duration v1 keys including legacy aggregates. Use a separate
binary CPU subject suffix in accepted_ms, which v1 readers preserve.
Remove measured_checks. Move evaluation samples and plans to private storage,
keyed by system, selection and source inputs. Recompare with current limits.
Health initializes missing floors after passing absolute gates. Publish
changes explicitly from a fresh retained report with check health update.

Ship evaluation 2 and health 5 together because plans and digest plus full
score records were required. Keep health algorithm 2 and config 3. Catalog
25 adds optional wallMultiplier and maxReplays. Explain the policy in release
notes and once at conversion. Run bloomery config upgrade --dry-run then
bloomery config upgrade. Validate before replacement, preserve all systems,
nullable scores and comparison policy, and review the VCS diff. Repeat to
verify idempotence. Resolve conflicting decisions per key. Never regenerate
reviewed files from observations. Recheck with warm and cold caches.
