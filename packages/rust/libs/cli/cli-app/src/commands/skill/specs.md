---
name: bloomery-specs
description: Use when designing Bloomery requirements, linking tests to them or diagnosing missing evidence.
---

# Specify one behavior at a time

From the workspace root, run `bloomery spec list` and `bloomery spec show ID`.
Follow the existing area and feature design under `.bloomery/specs` or the
configured specs directory. Describe desired behavior in the design first.
Use an available `AREA-FEATURE-GROUP-001` style ID in an existing feature.

Adapt `bloomery spec add ID --title TITLE --ears TOML --design design/behavior.md`.
Replace TOML with a single shell-quoted inline table such as
`'{type="event",trigger="a report is requested",system="the CLI",action="print the report"}'`.
Every clause needs `type`, `system` and `action`. Add the following fields.

- `ubiquitous` needs no extra fields.
- `event` and `unwanted_behavior` need `trigger`.
- `state` needs `state` and `optional` needs `feature`.
- `complex` needs both `state` and `trigger`.

Use `bloomery spec set ID title TITLE` for a rename and `bloomery spec remove ID`
for a retired requirement. Reserve manual evidence for behavior that cannot
be tested automatically.

## Trace automated evidence

Replace ID with the literal requirement ID on each relevant test.

- Rust test attribute `#[cfg_attr(any(), bloomery("ID"))]`
- Nix check `passthru.bloomery = [ "ID" ];`
- Playwright test options `tag: ['@bloomery:ID']`

Keep each test to at most five requirements and each requirement to at most
five tests. Split broad stories or tests. Find unlinked tests with
`bloomery spec candidates`, inspect links with `bloomery spec trace ID` and
validate with `bloomery check`.

Use `bloomery review` for requirements needing human review. Check `specs`
for the root directory and `scanners` for discovery settings. Match source
paths in `scanners.rust`, `scanners.nix` and `scanners.playwright` before
changing evidence policy under `checks.specifications`.

Map ownership under `checks.specifications.crates` using
`checks.specifications.crates.<manifest>`. Investigate an existing waiver
by its scope before changing a test. Look in
`checks.specifications.requirementExceptions` for
`checks.specifications.requirementExceptions.<id>`, in
`checks.specifications.testExceptions` for
`checks.specifications.testExceptions.<test>` and in
`checks.specifications.untiedExceptions` for
`checks.specifications.untiedExceptions.<path>`.

For future work, keep the requirement in its group with `manual = false`
and `planned = true`. Review the backlog with `bloomery spec list --planned`.
Remove `planned` when adding the first test. Planned work contributes
neither evidence nor requirements toward crate minimums.

Run a full `bloomery check` to see which requirements have references
but no running evidence. Check the evaluated `passthru.bloomery` IDs and
the owning crate's `:test` or `:doctest` check. Ignored Rust tests cannot
supply evidence. Cache hits count. Partial runs leave this rule unevaluated.
Use `checks.specifications.notRun = "report"` (default) during review.
Set it to `"deny"` to fail on `checks.specifications.notRunSystems`
(default `["x86_64-linux"]`). Other systems still report.

Page through retained findings with
`bloomery check evidence --run RUN --offset 0`. A service check running an ignored Rust test must list
its ID. Unresolved ignore guards appear as “may be ignored” and do not
trigger denial. Feature-disabled Rust tests and skipped Playwright tests
can still count because this check evaluates the plan before execution.
