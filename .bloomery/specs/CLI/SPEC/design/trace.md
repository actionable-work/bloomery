# Traceability projections

`bloomery spec trace` and `bloomery spec candidates` are read-only projections
over the resolved requirement model and the statically discovered test sites.
Both require the shared root `flake.nix` and `.bloomery/config.toml`
preflights. When specification management is disabled,
the ID and candidate projections report an error naming the disabled management instead of loading a
requirement model. Neither mutates the specification tree, configuration, or lockfiles,
and neither executes tests.

```text
declared requirements ──┐
                        ├──► trace:    requirement → tied tests
discovered test sites ──┘   candidates: test sites → no requirement
```

## Trace

`bloomery spec trace ID...` accepts one or more exact requirement IDs. For each
ID it reports the record identity and every statically discovered test
reference tied to it: scanner kind (`rust`, `playwright`, or `nix`), repository-
relative source path, and line. A requirement with no tied tests is reported
with an empty reference list and succeeds; the missing evidence itself is a
[check](../../CHECK/README.md) error, not a trace error. An ID absent from the
declared model is a usage error naming the ID.

Reference ordering is deterministic by scanner, path, and line. Trace uses the
same `scanners.*` configuration and static boundary as
[static evidence scanning](../../../PARSER/SCANNING/README.md).

### Full static report

`bloomery spec trace --report` accepts no IDs and returns the complete
[versioned static report](../../../PARSER/WORKSPACE/design/static-report.md).
It uses the same filesystem library entry point and explicit parsed
configuration. Disabled specifications, malformed specifications and scanner
failures remain report content. Shared configuration and flake preflights still
apply. JSON carries `result.report` under operation `trace_report`. Human output
shows scope, stage completeness and diagnostics. Exit zero means the report was
produced, including when it contains static findings or incomplete analysis.
It does not mean tests passed or approval was granted.

`--rust-cfg JSON` requires `--report` and supplies the explicit cfg context:
optional `target` string, optional `features` array, `flags` object of Booleans
and `values` object of string arrays. Unknown keys and invalid shapes are usage
errors. The target is a label; no host or target facts are inferred. This same
normalized context is accepted by the virtual-tree and filesystem libraries.
Its optional `cargo_test` object requires `manifest` and `name` strings and
selects one explicitly declared integration-test entrypoint. Invalid selector
shape or noncanonical manifest paths are usage errors; manifest/target failures
are static report findings. No additional command or discovery source is used.
Selected targets include direct out-of-line module membership and inherited
gates, with explicit module completeness and unresolved nested membership.
Default and cfg-scoped reports expose independent Rust ignored-test eligibility;
unresolved harness eligibility cannot credit static coverage.

## Candidates

`bloomery spec candidates` lists discovered test sites that carry no
requirement reference. Each candidate reports the scanner kind, the test name
when available, the repository-relative path, and the line. Ordering is
deterministic by scanner, path, and line.

Candidates are advisory graduation input. The command does not create
requirements, does not assign identifiers, and does not fail because untied
tests exist. Tests referencing an unknown or manual requirement are not
candidates; those relationships are errors owned by check.

## Discovery boundary

Test sites are discovered only where the configured scanner can identify a test
declaration statically. Rust test functions and Playwright `test(...)` calls
are discoverable whether or not they carry a requirement tag. Nix test files are
selected by `scanners.nix.testPaths`, which defaults to `["**/*.test.nix"]`: a
matched file with `passthru.bloomery` metadata is tied, and one without metadata
is an untied candidate. Discovery does not evaluate Nix, so a Nix check outside
the configured test paths is not a candidate. See
[test discovery](../../../PARSER/SCANNING/design/test-discovery.md).

## Output

Human output follows the shared
[presentation grammar](../../INTERFACE/design/presentation.md) and prints a
heading per requirement or a flat candidate list, using the shared identifier,
info, and status roles for IDs, scanner kinds, and source locations. `--json`
carries the payload as the `result` of the shared
[JSON envelope](../../INTERFACE/design/output.md#json-envelope): trace carries a
record per requested requirement with its tied test references, and candidates
carries an array of test-site records. JSON is deterministic and contains no ANSI
escapes.

## Planned requirements

A requirement may set `planned = true` alongside `manual = false`.
The default is false. Validate its design and wording, reject automated
references and exclude it from coverage and crate minimums. List planned
IDs and their count when checking specifications. Filter the catalogue
with `bloomery spec list --planned`.

## Running evidence

A full check joins the source inventory with successfully evaluated checks
before filtering cache hits. Accept IDs from check metadata and eligible
Rust references from crates with a test or doctest check. Combined and
split runs share the test attribute. Keep Playwright bindings in scope.
Report each inactive requirement once with its locations and reasons.
Apply denial only on configured systems. Partial selections leave running
evidence unevaluated. Static reports describe bindings and harness eligibility.

Preserve suite and component IDs through wrappers and aggregate checks.
Read direct metadata first, then passthru. Isolate malformed evidence to its
check. Scope nested Rust harnesses by flake and crate. Evaluate ignore
guards with the plan system and Miri disabled. Report uncertain guards
separately without denial. A service check can supply an ignored test's ID.

A check lists the workspace crates whose ignored tests it runs in
`passthru.bloomeryRunsIgnored`. While that check is in the evaluated plan,
references on ignored tests of those crates count as running. A name means
a crate of the flake that declares it, at any depth. Composing a check
records that flake and check in `bloomeryRunsIgnoredFrom`; aggregates keep
every entry. That field is internal to composition, not something a
repository writes. Nothing is credited when the flake is uncertain. Reject a
name that is no crate of its flake and a crate without an ignored test in
the scanned paths. The
declaration is trusted: evaluation cannot see which tests a check runs, so
it names a whole crate and has no test filter. A failing declaring check
fails the run like any other check. An inactive ignored reference names the
declaration that would count it.

Show budget warnings first and state how many notices were omitted.
Show planned IDs only for a nonempty backlog. Link the inactive count to
`bloomery check evidence --run RUN` with offset and limit paging.

Resolve parent IDs first. For an unknown reference on an elevated check,
consult the named child's specifications. Accept only automated, unplanned
requirements there and keep them out of the parent coverage total.
