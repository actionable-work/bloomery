# Skill export

Match exported names to the architecture guide in export order.
Explain how crate boundaries limit rebuilds and how to review dependency edges.
Teach test isolation, model comparisons, fault injection and parallel cases.
Pair focused checks with full verification and teach how to locate slow cases.
Embed independent workflows so agents load only relevant instructions.
Checks cover selection, timings, flake investigation and baseline review.
Show how to isolate concurrent tests and distinguish admission waits,
store lookups and background uploads when measuring a warm check.
Nix check examples scope source inputs to the files a check actually reads.
Nix check design covers module isolation, profiling and evaluation budgets.
Require examples for every parser command path and inline names for every
catalog table, including parameterized tables and their parents. Specifications
cover EARS and evidence links. Workspace maintenance pairs configuration
upgrades with dependency and lock synchronization. Explain how to choose
integration tests, private test modules and test fixtures, and how to verify
that a test edit preserves production derivations. Each SKILL.md starts with
YAML name and use-case description fields. Keep every CLI example in an inline
code span and validate its complete argument list with the production parser.

Run without workspace preflight. Print complete Markdown documents in stable
order by default. With an output directory, create one named directory per
skill. Check all destinations for conflicts before writing. Force replaces
only skill documents and never follows skill directory or file symlinks.
The global write policy permits previews and rejects file export.
JSON returns the documents for previews or written paths for file exports.
