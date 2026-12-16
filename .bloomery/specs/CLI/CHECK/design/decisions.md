# Decision files

Keep global limits in configuration. Commit only reviewed decisions and
the metadata required to interpret them.

| Default path | schema_version | Decision |
| --- | --- | --- |
| .bloomery/test-duration-summary.json | 1 | accepted_ms map of subject keys to positive integer milliseconds |
| .bloomery/eval-cost-summary.json | 2 | checks map of system-qualified IDs to nonempty accepted maps of thunks or allocated_bytes ceilings |
| .bloomery/code-health-summary.json | 5 | algorithm_version, scoring and selection policy, workspace and manifest-keyed crate reference floors in integer hundredths |
| benchmarks/quick/budgets.json | 1 | accepted graph counts and thunks and allocated_bytes baselines |
| packages/rust/libs/cli/check-command/src/check_command/tests/invocations.json | 1 | accepted Nix invocation counts by case |

Use nonempty ASCII letters, digits, underscores and hyphens for each
component of dot-joined benchmark keys. Reserve dots for separators.

Respect configured duration and health paths. Missing cost files mean empty
allowances. An unlisted subject faces the configured gate immediately.
Review additions, increases and removals explicitly in version control.
Only explicit initialization adds missing allowances. Never raise or retire them automatically.
Keep samples, input hashes, measured coverage, evaluation plans and diagnostic
breakdowns in run storage. Cache loss cannot change policy.

Validate the entire file before use. Reject duplicate keys, invalid identities,
invalid values, unknown fields and unsupported versions without replacement.
Explicit --init-eval-costs may repair malformed evaluation decisions after
successful measurement. Retain individually valid allowances.
Offer a lossless read projection for supported legacy decisions. Never infer
permission from an observation. Keep migrations explicit.

Compare typed decisions before writing during checks. On equality, skip even
the temporary file. Encode changed decisions as two-space UTF-8 JSON with
recursive bytewise key order, stable number spelling, LF and one final newline.
Separate sibling entries in each summary map with a blank line so Git can
merge value edits to distinct existing entries, including neighbours.
Adding or removing entries may conflict with nearby edits because commas
change and Git can align identical blank lines differently.
Accept existing JSON whitespace.
A writing `bloomery config upgrade` normalizes layout even when decisions agree.
Validate distinct repository-contained destinations and atomically replace
each changed file. Preserve originals on failure. No-write leaves all intact.

## Legacy projections

Read validated duration v1 accepted_ms unchanged, evaluation v1 checks'
nonempty accepted maps and health v4 overall scores converted exactly to
hundredths with their comparison policies. Preserve nulls and all systems.
Convert in place with config upgrade. Review the version control diff.

Reject invalid decisions before writing config. Identify the file and explain how to repair or restore it and retry.
After upgrade, recommend `bloomery check --init-durations` and
`bloomery check --init-eval-costs` for enabled budgets.
