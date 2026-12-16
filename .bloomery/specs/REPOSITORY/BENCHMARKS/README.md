---
id: BENCHMARKS
name: Bloomery Benchmark Subflakes
tagline: Gate evaluation and rebuild costs and compare incremental build and check timings.
description: |
  The benchmarks feature defines a repository-local set of benchmark subflakes
  and a hyperfine driver that measure incremental Rust build and `nix flake
  check` timings for Bloomery and comparable ecosystem builders over two
  fixture groups: a simple single-dependency workspace and a standard axum and
  clap workspace. It covers alternative selection, fixtures, mutation
  scenarios, and the measurement harness. Timed benchmark execution is a local and weekly
  measurement workflow and is not part of `bloomery check`.
---

# Benchmark Subflakes

The default suite gates offline evaluation and rebuilds on simple, standard
and generated large fixtures. Local and weekly timing comparisons use two fixture
workspaces (`simple` and `standard`), one builder subflake per ecosystem
alternative, and a hyperfine harness that compiles the same scenarios through
each builder for each fixture group.

## Design documents

- [Alternative selection](design/alternatives.md)
- [Benchmark fixtures](design/fixtures.md)
- [Scenarios and mutations](design/scenarios.md)
- [Harness and reporting](design/harness.md)
- [Benchmark results](design/results.md)
- [Quick benchmarks](design/quick.md)

## Scope

The feature owns the `benchmarks/` tree, including its subflake, the builder
subflake contract, the scenario catalog, the measurement harness, the
derivation expectations, and the benchmark result logs. The benchmarks subflake
exposes the `bench` runner app; the root flake exposes a second `bench` runner
app. The root flake also exposes a Bloomery-only `bench-quick` comparison.
Automated validation covers harness and fixture structure, deterministic
performance budgets and timing reports. Timings are observational. The
reusable builders under test remain owned by [NIXLIB](../../NIXLIB/README.md)
and the ecosystem projects they wrap.
