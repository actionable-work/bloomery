# Documentation page catalog

The `bloomery-content` library exposes a static catalog of documentation pages.
Each page contains a slug, title, category, description, display order, and
embedded Markdown content. The catalog supports listing all pages, looking up a
page by slug, and grouping pages into categories for navigation.

The current pages are `overview`, `quickstart`, `architecture`, `profiles`,
`api`, `overrides`, `matrix`, and `benchmarks`. Their Markdown sources live in
`packages/rust/libs/docs/content/src/docs/` and are included at compile time.

The colocated overrides guide pairs Rust test placement and additive fixtures
with a derivation comparison on a test edit. The quickstart explains how to
measure warm checks, interpret wait categories and follow background uploads.
Explain how to choose test boundaries, prove invariants and verify a batch
of related changes. Show how integration modules share one program.
Explain shared allocator and startup effects, when to repeat verification
and which targets skipped comparison. Distinguish equivalent combination
settings from the one-time test rerun after a runner update.
Exercise the override example and its exported workspace counterpart on a
common fixture. Require identical derivations and verify that module and
fixture edits change only the test and unused-dependency checks.

The same library provides Markdown-to-HTML rendering for the documentation UI.
A fenced code block may carry a Bloomery role token after its language token,
such as `toml bloomery-config`. Rendering uses only the first info-string token
as the displayed language label and ignores trailing role tokens, which are
consumed by [DOCS/CONSISTENCY](../../CONSISTENCY/README.md). Content data and
rendering do not own HTTP routes or server startup; those responsibilities
belong to [DOCS/UI](../../UI/README.md) and [DOCS/SERVER](../../SERVER/README.md).
