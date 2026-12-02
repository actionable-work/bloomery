# Comparison modes

## Mode model

Every fixture, builder, and scenario is measured in two comparison modes:

| Mode | Question answered |
| --- | --- |
| `idiomatic` | How fast is each builder when configured the way its own documentation recommends? |
| `equivalent` | How fast is each builder when every builder compiles with the same flags and check scope? |

Modes are reported separately and never mixed in one ratio.

## Mode selection

`benchmarks/modes/<mode>/flake.nix` exposes `lib.mode`, the mode name. Every
builder subflake declares a `mode` input defaulting to
`path:../../modes/idiomatic` and branches on `mode.lib.mode`. The harness
selects a mode with `--override-input mode path:benchmarks/modes/<mode>`, the
same mechanism that selects the fixture.

Bloomery reads its settings from the fixture's `.bloomery/config.toml`. Each
mode directory carries a complete `bloomery-config.toml`; the harness copies it
over the fixture's config after every baseline restore, so seeding,
preparation, and timing all see the mode's settings. Both fixtures share one
config, which equals the idiomatic mode's, so a fixture evaluated on its own is
in the idiomatic mode.

## Check scope

Modes compare compilation work: package builds, tests, doctests, clippy, and
docs. Formatting, dependency-policy, and audit checks are left out for every
builder, including the ones crane's and Bloomery's templates recommend.
Bloomery's treefmt and lock-consistency checks are always generated and are
recorded as a gap.

## Idiomatic mode

Each builder follows its documented project pattern:

| Builder | Package | Checks |
| --- | --- | --- |
| bloomery | `mkFlake` defaults, including the lld linker | `bloomery init` compilation checks: per-crate type check, package, test, clippy, doc, and doctest |
| crane | quick-start-workspace pattern: `buildDepsOnly`, `buildPackage` with `-p app` and `doCheck = false` | package, `cargoClippy --all-targets -- --deny warnings`, `cargoDoc` with `RUSTDOCFLAGS=--deny warnings`, `cargoNextest` |
| naersk | `buildPackage` with `-p app` | package, `mode = "test"`, `mode = "clippy"` |
| rustPlatform | `buildRustPackage` with the nixpkgs default `doCheck = true` | package (its check phase runs the tests) |
| cargo2nix | `makePackageSet` with a rust-overlay toolchain at the nixpkgs rustc version | package, `rustBuilder.runTests` per member |
| crate2nix | generated `Cargo.nix` with `buildRustCrate` defaults | package, `runTests = true` per member |

## Equivalent mode

Every builder compiles workspace and registry crates with Cargo's effective
release flags for the fixture profile:

| Setting | Value |
| --- | --- |
| optimization | `-Copt-level=3` |
| codegen units | 16 |
| bitcode | `-Cembed-bitcode=no` |
| LTO | off |
| linker | stdenv default `cc` |
| test binaries | release profile |
| toolchain | nixpkgs `rustc` and `cargo` |

Builder configuration:

| Builder | Package | Checks |
| --- | --- | --- |
| bloomery | `bloomery-config.toml`: `linker = "system"`, `-Cembed-bitcode=no` for `rustc` and `test`, `checks.profile = "release"`, and a test profile matching the release profile | per-crate package, test, clippy, doc, and doctest; type checks disabled |
| crane | `buildPackage` with `-p app` and `doCheck = false` | package, `cargoTest`, `cargoClippy -- --deny warnings`, `cargoDoc` with `RUSTDOCFLAGS=--deny warnings` |
| naersk | `buildPackage` with `-p app` | package, `mode = "test"`, `mode = "clippy"`, `doDoc = true` with `doDocFail` |
| rustPlatform | `buildRustPackage` with `doCheck = false` | package, release `cargo test --workspace` in a check-phase-only derivation |
| cargo2nix | `makePackageSet` with the nixpkgs toolchain | package, `rustBuilder.runTests` per member |
| crate2nix | `buildRustCrate` with 16 codegen units and `-Cembed-bitcode=no` | package, `runTests = true` per member, `useClippy` with `capLints = "forbid"` and `-Dwarnings` per member |

Clippy lints library and binary targets with warnings denied. Docs cover
workspace crates only with rustdoc warnings denied.

cargo2nix's `compileMode = "doctest"` runs `cargo test --doc` against the
workspace root's virtual manifest and ignores the failure, so it tests nothing
and is left out of both modes.

## Builder declarations

Each builder subflake exposes `lib.benchmark` for the selected mode:

| Key | Content |
| --- | --- |
| `coverage.<kind>` | the check names providing `test`, `clippy`, `doc`, and `doctest` coverage, taken from the subflake's own check attribute sets |
| `granularity` | `per-crate` or `workspace` |
| `settings` | `linker`, `codegenUnits`, `tests`, and `toolchain` |
| `gaps` | deviations the coverage lists cannot express |

The harness evaluates each declaration once per mode and builder, fails that
builder's cells when a declaration names a check the subflake does not expose,
and records the declarations in the run metadata. The report renders the
feature matrix, compiler settings, `*` markers, and recorded gaps from those
records only, so it states what was measured.

## Recorded gaps

Each mode's report lists, in order:

- the mode's own gaps from the scenario catalog: idiomatic check scopes follow
  each builder's documentation, and in the equivalent mode build scripts and
  proc-macros follow each builder's own optimization level;
- for each builder, the coverage kinds its declaration leaves empty; and
- each builder's declared `gaps`: Bloomery's treefmt and lock-consistency
  checks, rustPlatform's idiomatic package build running the tests, and naersk's
  equivalent doc check building the workspace first.

The compiler settings table shows every builder's linker, codegen units, test
profile, and toolchain source, so a builder off the nixpkgs toolchain, such as
idiomatic cargo2nix on rust-overlay, is visible.
