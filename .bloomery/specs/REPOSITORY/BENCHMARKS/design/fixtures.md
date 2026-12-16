# Benchmark fixtures

## Layout

```text
benchmarks/
├── flake.nix                       # benchmark subflake: the bench app
├── run.sh                          # hyperfine entry point
├── harness/                        # mutation, preparation, and report helpers
├── fixtures/
│   ├── simple/                     # small binary + library, one registry dependency
│   └── standard/                   # multi-member workspace with axum and clap
├── results/
│   ├── current.md                  # regenerated snapshot of the latest run
│   └── history.json                # appended run history over time
└── flakes/
    ├── bloomery/flake.nix
    ├── crane/flake.nix
    ├── dream2nix/flake.nix
    ├── nix-cargo-integration/flake.nix
    ├── crate2nix/flake.nix
    ├── naersk/flake.nix
    └── rustPlatform/flake.nix
```

Each subflake is a self-contained flake. It pins its builder input and takes the
fixture workspace as a `workspace` path input. The harness overrides that input
per fixture with `--override-input workspace path:benchmarks/fixtures/<group>`,
so every builder compiles the same bytes for a given group.

## Fixture groups

Two groups are measured separately:

| Group | Contents |
| --- | --- |
| `simple` | `app` binary and `util` library; `app` depends on `util`; one crates.io dependency (`itoa`) |
| `standard` | `app`, `server`, `shared`, `leaf`, `util`, `macros`, and `build` members; `server` uses `axum` and `app` uses `clap` |

The standard group is a Cargo workspace with a stable dependency graph:

| Member | Kind | Role |
| --- | --- | --- |
| `app` | bin | default build target; depends on `clap`, `server`, `shared`, `leaf` and `build` |
| `server` | lib | depends on `axum`, `shared` and `leaf` |
| `shared` | lib | depends on `util` |
| `leaf` | lib | depends on `util` and `macros`; carries a doctest |
| `util` | lib | internal dependency consumed by `shared` and `leaf`; carries unit tests |
| `macros` | proc-macro | consumed by `leaf` to exercise the proc-macro path |
| `build` | lib | carries a `build.rs` build script |

Both groups declare their crates.io dependencies in
`[workspace.dependencies]` and include unit tests. Both expose
`crates/app` and `crates/util`, an integration test under `crates/app/tests/`
and a switchable util feature for the quick matrix.

Use Cargo's default release profile for standard. Cover member behavior with
30–50 unit tests and fenced Rust examples asserting results in two libraries.
Have app use the build member's generated value. Request different util
features from shared and leaf so separate member contexts exercise distinct
compile units.

## Large workspace

Generate the large fixture only for quick evaluation. Use at least 50
workspace members and exactly 400 distinct reachable nonmember stub packages plus itoa.
Generate stub sources, manifests, configuration and matching Cargo and
Bloomery locks from fixed inputs in stable order. Require byte-identical
trees across output directories. Include app, util and the same edit
targets as simple. Keep generation offline and independent of host paths,
clock, randomness and local registry state.

## Builder contract

Every builder subflake exposes, for each selected system:

- `packages.<system>.default`, the built `app` binary; and
- `checks.<system>.*`, the builder's idiomatic check derivations.

The harness addresses only these attributes, so the same commands run against
every builder and fixture. The default system set is the benchmark system set,
narrowed to one target platform for measurement.

## Check isolation

The `benchmarks/` directory is a separate flake. It is not declared in the root
`.bloomery/config.toml` `[flakes]` table, and its builder outputs stay outside the root
flake. The root quick check evaluates fixture graphs independently. Adding an alternative input therefore does not change root flake
evaluation, and `bloomery check` does not compile benchmark fixtures. The
benchmark subflake exposes the `bench` runner app; the root flake exposes a
second `bench` runner app.

## Validation

A structural check under `nix/checks/` evaluates the benchmark subflakes and
asserts the builder contract: fixture input, `packages.default`, non-empty
`checks`, pinned inputs, both fixture groups, and shared scenario targets. It
does not run timed measurements and is the automated evidence for the fixture
and alternative requirements.