| `packages/rust/libs/cli/daemon-client` | `bloomery-daemon-client` | `CLI/DAEMON` |
# Physical repository layout

Bloomery is a Rust workspace and a Nix library. Its top-level layout separates
Rust binaries and libraries, reusable Nix implementation, flake checks, test
workspaces, and repository-local Bloomery metadata.

| Path | Purpose |
| --- | --- |
| `Cargo.toml`, `Cargo.lock` | Rust workspace membership and locked dependencies. |
| `packages/rust/bins/` | Thin executable entry points. |
| `packages/rust/libs/shared/` | Library crates shared across application layers. |
| `packages/rust/libs/cli/` | CLI parsing, application, command, and presentation libraries. |
| `packages/rust/libs/docs/` | Documentation content, UI, and server libraries. |
| `packages/playwright/` | Browser suites for the docs site and runner integration tests. |
| `lib/` | Reusable Nix library: builders, workspace discovery, profiles, overrides, locks, docs, and modules. |
| `templates/` | Bundled scaffolding templates copied by `bloomery init`; each immediate child is a template named by its directory. |
| `nix/checks/` | Flake checks, including documentation asset validation and workspace checks. |
| `nix/lib/` | Shared Nix helpers used by the flake. |
| `tests/` | Isolated Rust and Nix-only consumer workspaces, integration fixtures, and test support. |
| `benchmarks/` | Benchmark subflake: fixture groups, per-builder subflakes, and the hyperfine harness; outside root flake composition. |
| `.bloomery/config.toml` | Required Bloomery configuration: scanner and spec targets plus the Nix build tables consumed by the flake interface. |
| `.bloomery/specs/` | Bloomery area and feature specifications for this repository. |
| `.bloomery/docs.manifest.toml` | Repository-local documentation coverage manifest read by the repository's documentation consistency check, mapping authored documentation surfaces to specification features. |

The Rust workspace contains these binaries and libraries:

| Package path | Package | Spec ownership |
| --- | --- | --- |
| `packages/rust/bins/cli` | `bloomery-cli` | `CLI/INTERFACE` |
| `packages/rust/bins/dependency-policy` | `bloomery-dependency-policy` | `NIXLIB/GRAPH` |
| `packages/rust/libs/cli/cli-app` | `bloomery-cli-app` | `CLI/INTERFACE` |
| `packages/rust/libs/cli/cli-parser` | `bloomery-cli-parser` | `CLI/INTERFACE` |
| `packages/rust/libs/cli/cli-types` | `bloomery-cli-types` | `CLI/INTERFACE` |
| `packages/rust/libs/cli/cli-output` | `bloomery-cli-output` | `CLI/INTERFACE` |
| `packages/rust/libs/cli/nix` | `bloomery-nix` | `CLI/BUILD`, `CLI/CHECK`, `CLI/DISK` |
| `packages/rust/libs/cli/check-command` | `bloomery-check-command` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-catalog` | `bloomery-check-catalog` | `CLI/CHECK` |
| `packages/rust/libs/cli/nix-progress` | `bloomery-nix-progress` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-eval` | `bloomery-check-eval` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-health` | `bloomery-check-health` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-output` | `bloomery-check-output` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-retrieval` | `bloomery-check-retrieval` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-selection` | `bloomery-check-selection` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-storage` | `bloomery-check-storage` | `CLI/CHECK` |
| `packages/rust/libs/cli/check-support` | `bloomery-check-support` | `CLI/CHECK` |
| `packages/rust/libs/shared/check` | `bloomery-check` | `CLI/CHECK`, `PARSER/WORKSPACE` |
| `packages/rust/libs/cli/build-command` | `bloomery-build-command` | `CLI/BUILD` |
| `packages/rust/libs/cli/config` | `bloomery-config` | `CLI/CONFIG` |
| `packages/rust/libs/cli/daemon` | `bloomery-daemon` | `CLI/DAEMON` |
| `packages/rust/libs/cli/daemon-config` | `bloomery-daemon-config` | `CLI/DAEMON` |
| `packages/rust/libs/cli/daemon-status` | `bloomery-daemon-status` | `CLI/DAEMON` |
| `packages/rust/libs/cli/disk` | `bloomery-disk` | `CLI/DISK` |
| `packages/rust/libs/cli/init` | `bloomery-init` | `CLI/INIT` |
| `packages/rust/libs/cli/review` | `bloomery-review` | `CLI/REVIEW` |
| `packages/rust/libs/cli/spec` | `bloomery-spec` | `CLI/SPEC` |
| `packages/rust/libs/cli/sync` | `bloomery-sync` | `CLI/SYNC` |
| `packages/rust/libs/cli/lockfile` | `bloomery-lockfile` | `CLI/SYNC` |
| `packages/rust/libs/shared/config-model` | `bloomery-config-model` | `PARSER/CONFIGURATION` |
| `packages/rust/libs/shared/policy-model` | `bloomery-policy-model` | `PARSER/CONFIGURATION` |
| `packages/rust/libs/shared/spec-model` | `bloomery-spec-model` | `PARSER/REQUIREMENTS` |
| `packages/rust/libs/shared/test-model` | `bloomery-test-model` | `PARSER/SCANNING` |
| `packages/rust/libs/shared/model` | `bloomery-model` | `PARSER/CONFIGURATION`, `PARSER/REQUIREMENTS` |
| `packages/rust/libs/shared/schema` | `bloomery-schema` | `PARSER/CONFIGURATION`, `PARSER/REQUIREMENTS` |
| `packages/rust/libs/shared/glob` | `bloomery-glob` | `CLI/CHECK`, `PARSER/WORKSPACE` |
| `packages/rust/libs/shared/workspace` | `bloomery-workspace` | `PARSER/REQUIREMENTS`, `PARSER/WORKSPACE` |
| `packages/rust/libs/shared/scanning` | `bloomery-scanning` | `PARSER/SCANNING` |
| `packages/rust/libs/shared/test-macros` | `bloomery-test-macros` | Proc-macro build-graph fixture in `NIXLIB/GRAPH` |
| `packages/rust/bins/docs` | `bloomery-docs` | `DOCS/SERVER` |
| `packages/rust/libs/docs/docs-server` | `bloomery-docs-server` | `DOCS/SERVER` |
| `packages/rust/libs/docs/content` | `bloomery-content` | `DOCS/CONTENT` |
| `packages/rust/libs/docs/ui` | `bloomery-ui` | `DOCS/UI` |
| `packages/rust/bins/docs-check` | `bloomery-docs-check` | `DOCS/CONSISTENCY` |
| `packages/rust/libs/docs/consistency` | `bloomery-docs-consistency` | `DOCS/CONSISTENCY` |

The Nix workspace-check integration is described with
[CLI/CHECK](../../../CLI/CHECK/design/workspace-check.md). This layout map
records where that integration and the broader Nix library live; the detailed
contracts of those Nix subsystems remain outside this feature's scope.
[Source isolation](../../../NIX/SOURCES/README.md) owns fileset selection and
rebuild boundaries for the reusable builders and repository test-support inputs.

## Repository self-composition

The repository composes its isolated consumer workspaces through the native
sub-flake mechanism. `.bloomery/config.toml` declares each `tests/<name>`
workspace as a named `[flakes.<name>]` entry with check elevation enabled, and
the root flake exposes their checks through `mkFlake` sub-flake expansion.

Benchmark subflakes under `benchmarks/` are not declared as configured
sub-flakes. They pin ecosystem builder inputs and are evaluated and built only
by the benchmark harness, so they add no root flake outputs or inputs. The
`benchmarks/` directory is its own flake: it exposes the `bench` runner app and
records the derivation expectations used to verify each benchmark. The root
flake exposes the same `bench` runner app. The benchmark contract is specified by
[BENCHMARKS](../../BENCHMARKS/README.md).

## Private Rust test inputs

The CLI application, check command, scanner and unused dependency checker
declare their separate private test modules in member `overrides.nix` files.
Only the test and all-target sources include those modules and helpers.
Check the actual source trees used by the root workspace so the release CLI
can keep its derivation when a test changes.

## Fixture dependency versions

Resolve registry package IDs and source expectations from `Cargo.lock` in
fixtures maintained by `bloomery sync --update`. Tests comparing derivation
identity hold the dependency resolution fixed while varying local sources.
Offline index fallback tests pair a fixed Cargo resolution with the matching
index snapshot.

## Library unit tests

The root `core:unit-tests` check inspects the root flake's own package and
check names. Colocated cases share identical fixture outputs, formatter
configurations and source signatures. Distinct inputs and entry points retain
independent evaluations.
