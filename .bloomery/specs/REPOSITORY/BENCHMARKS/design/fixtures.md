# Benchmark fixtures

## Layout

```text
benchmarks/
├── flake.nix                       # benchmark subflake: the bench app
├── run.sh                          # hyperfine entry point
├── harness/                        # mutation, preparation, and report helpers
├── modes/
│   ├── idiomatic/flake.nix         # lib.mode = "idiomatic"
│   └── equivalent/                 # lib.mode = "equivalent" and bloomery-config.toml
├── fixtures/
│   ├── simple/                     # small binary + library, one registry dependency
│   └── standard/                   # multi-member workspace with axum and clap
├── results/
│   ├── current.md                  # regenerated snapshot of the latest run
│   └── history.json                # appended run history over time
└── flakes/
    ├── bloomery/flake.nix
    ├── crane/flake.nix
    ├── cargo2nix/flake.nix
    ├── crate2nix/flake.nix
    ├── naersk/flake.nix
    └── rustPlatform/flake.nix
```

Each subflake is a self-contained flake. It pins its builder input, takes the
fixture workspace as a `workspace` path input, and takes the comparison mode as
a `mode` path input. The harness overrides those inputs with
`--override-input workspace path:benchmarks/fixtures/<group>` and
`--override-input mode path:benchmarks/modes/<mode>`, so every builder compiles
the same bytes for a given group and mode.

## Fixture groups

Two groups are measured separately:

| Group | Contents |
| --- | --- |
| `simple` | `app` binary and `util` library; `app` depends on `util`; one crates.io dependency (`itoa`) |
| `standard` | `app`, `server`, `shared`, `leaf`, `util`, `macros`, and `build` members; `server` uses `axum` and `app` uses `clap` |

The standard group is a Cargo workspace with a stable dependency graph:

| Member | Kind | Role |
| --- | --- | --- |
| `app` | bin | default build target; depends on `clap`, `server`, `shared`, and `leaf` |
| `server` | lib | depends on `axum`, `shared`, and `leaf` |
| `shared` | lib | depends on `util` |
| `leaf` | lib | depends on `util` and `macros`; carries a doctest |
| `util` | lib | internal dependency consumed by `shared` and `leaf`; carries unit tests and an integration test |
| `macros` | proc-macro | consumed by `leaf` to exercise the proc-macro path |
| `build` | lib | carries a `build.rs` build script |

Both groups declare their crates.io dependencies in
`[workspace.dependencies]` and include a member with unit tests. Both carry
`crates/util/tests/integration.rs`. In the standard group `clap_lex` is locked as
a transitive registry crate reached only through `clap`. Their release
profile sets only `opt-level = 3`, so every builder can honour the whole
profile. Their `.bloomery/config.toml` files are identical to the idiomatic
mode's config; the harness replaces them per
[Comparison modes](modes.md#mode-selection). Both expose
`crates/app`, `crates/util`, and the `util` integration test, so scenario
targets are fixture-agnostic unless a scenario declares `fixtures`.

## Builder contract

Every builder subflake exposes, for each selected system:

- `packages.<system>.default`, the built `app` binary; and
- `checks.<system>.*`, the check derivations its mode defines.

Codegen builders also expose `apps.<system>.generate`, their pinned generator.

The harness addresses only these attributes, so the same commands run against
every builder and fixture. The default system set is the benchmark system set,
narrowed to one target platform for measurement.

## Check isolation

The `benchmarks/` directory is a separate flake. It is not declared in the root
`.bloomery/config.toml` `[flakes]` table, and the root flake does not reference
it, so benchmark packages, apps, and checks do not contribute to the root flake
outputs. Adding an alternative input therefore does not change root flake
evaluation, and `bloomery check` does not compile benchmark fixtures. The
benchmark subflake exposes the `bench` runner app; the root flake exposes a
second `bench` runner app.

## Validation

Structural `benchmarks:<story>` checks under `nix/checks/benchmarks/` assert
the builder contract without timed measurements: fixture and mode inputs,
`packages.default`, non-empty `checks`, pinned inputs, both fixture groups,
both modes, the equivalent Bloomery config, and shared scenario targets. Each
check covers one requirement story, so no check names more requirements than
the repository test-breadth limit. Harness unit tests and a report rendered
from sample results back the harness and results stories the same way.