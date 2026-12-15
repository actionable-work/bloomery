# Quick benchmarks

A private Nix store isolates offline Bloomery evaluations. Both fixtures
contribute evaluator thunk counts and package and check derivation counts.
The standard fixture also runs with separate member contexts to bound the
cost of building shared dependencies when feature unification is disabled.
The simple fixture also measures new package derivations after each catalog
mutation against the same unmodified workspace. Only the package graph is
evaluated for mutations. Committed upper bounds include
an explicit tolerance. Failures identify the sample and explain budget renewal.

The manual runner warms the simple fixture and alternates baseline and working
tree builds. Each source edit forces fresh work on each side. The report pairs
relative median changes with median absolute deviations. Timing never gates CI.

A README-only control must preserve the entire simple package closure.
