# Decision files

Keep global limits in configuration. Commit only reviewed decisions and
the metadata required to interpret them.

| Default path | schema_version | Decision |
| --- | --- | --- |
| .bloomery/test-duration-summary.toml | 1 | ms map of subject keys to positive integer milliseconds |
| .bloomery/eval-cost-summary.toml | 2 | checks map of system-qualified IDs to nonempty accepted maps of thunks or allocated_bytes ceilings |
| .bloomery/code-health-summary.toml | 5 | algorithm_version, scoring and selection policy, workspace and manifest-keyed crate reference floors in integer hundredths |

Respect configured duration and health paths. Missing cost files mean empty
allowances. An unlisted subject faces the configured gate immediately.
Review additions, increases and removals explicitly in version control.
Only explicit initialization adds missing allowances. Retain limits for live subjects.
Keep samples, input hashes, measured coverage, evaluation plans and diagnostic
breakdowns in run storage. Cache loss cannot change policy.

Validate the entire file before use. Reject duplicate keys, invalid identities,
invalid values, unknown fields and unsupported versions without replacement.
Explicit --init-eval-costs may repair malformed evaluation decisions after
successful measurement. Retain individually valid allowances.
Read only TOML summaries. Reject a remaining JSON sibling with instructions
to run `bloomery config upgrade`, including during explicit evaluation repair.

Compare typed decisions before writing during checks. On equality, skip even
the temporary file. Encode UTF-8 TOML with recursively sorted keys, stable
numeric types, LF and a final newline. Separate tables with a blank line.
Use one table per entry, with `floor` for crates, `ms` for duration subjects
and `checks."<id>"` for evaluation metrics. End with a blank line
and a closing comment so an append leaves the last value independently editable.
Require Git to merge value changes, insertions, removals and appends at
different positions into the exact union. Divergent edits to the same value conflict.
Normalize layout during writing upgrades. Validate distinct repository-contained
destinations and atomically replace each changed file. No-write leaves all intact.

## Legacy projections

Read validated duration v1 accepted_ms without advisory derivations, evaluation v1 checks'
nonempty accepted maps and health v4 overall scores converted exactly to
hundredths with their comparison policies. Preserve nulls and all systems.
Accept compact and whitespace-separated JSON during upgrade. Project both
legacy and current schemas, then remove the JSON sources after publishing
all TOML files. Reject disagreements between coexisting versions. Review the version control diff.

Reject invalid decisions before writing config. Identify the file and explain how to repair or restore it and retry.
After upgrade, recommend `bloomery check --init-durations` and
`bloomery check --init-eval-costs` for enabled budgets.

## Generated file sizes

Compare generated files with the committed revision, using the JSON predecessor
for renamed summaries. Bound total bytes by live package, dependency, member,
check and test counts. Bound individual tables independently. Report the path,
actual bytes, limit and largest contributors. Reject unexpected entries.
Prune obsolete decisions during explicit refresh using complete inventories.
Preserve decisions outside measured coverage. Identical upgrades leave bytes untouched.

Scale selection limits by explicit member count and lock limits by features,
variants and their edges. Count each distinct selection map once. Recommend `bloomery sync` on oversized legacy locks.
Allow ordinary growth in Cargo and Nix locks while rejecting unreachable nodes.
