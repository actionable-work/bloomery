# bloomery

A pure Nix library for building Rust applications and workspaces directly from `Cargo.lock` and `rustc`, completely bypassing Cargo during builds. The Bloomery CLI separately provides `bloomery sync` to reconcile lockfiles before evaluation.

Inspired by `oxalica/nocargo`, this flake:
- **Direct `Cargo.lock` parsing**: Reads package versions and dependency trees purely in Nix using `builtins.fromTOML` (no external code generation).
- **Zero Git index inputs**: Eliminates the multi-gigabyte `crates.io-index` git repository input entirely.
- **Isolated resolution via `bloomery.lock`**: The `bloomery sync` CLI generates a static, lightweight lock manifest pinning active features and dependencies for instant (<1ms) evaluation.
- **Direct source fetching with zero IFD**: Downloads crates.io dependencies via `pkgs.fetchurl` using the SHA-256 checksums already recorded in `Cargo.lock`.
- **Pure `rustc` compiler driver**:
  - Compiles `.rlib` dependencies and `proc-macro` crates independently.
  - Automatically compiles and executes build scripts (`build.rs`), capturing generated environment variables, `cargo:rustc-cfg`, and native library link search paths.
  - Links rlib dependencies and workspace binaries using `rustc --crate-type bin` with default high-performance linkers (`lld` on Linux).
- **Checks without cargo**: Generates independent CI checks for unit tests (`rustc --test`), clippy (`clippy-driver`), documentation (`rustdoc`), doctests (`rustdoc --test`), package builds, and lock validation. Run `bloomery check` separately to combine static specification validation with the selected Nix checks; generated checks never invoke the top-level runner recursively.
- **Built-in DevShell & Apps**: Every workspace automatically generates a development shell (with `rustc`, `cargo`, `clippy`, `nix-fast-build`, the Bloomery CLI, direnv support) and runnable apps for its binaries and documentation.

---

## Check progress

In CI, with redirected stderr or with `TERM=dumb`, `bloomery check` prints
plain progress to stderr at each stage, every 30 seconds and at completion.
Set `BLOOMERY_PROGRESS_INTERVAL` to whole seconds or `0` to silence these lines.
Interactive terminals keep the live status line. `--json` suppresses both modes.

## Adopting test duration budgets

Set `checks.testDuration.enable = true` in `.bloomery/config.toml`. Before
editing tests, run `bloomery check --init-durations` on each CI system and
commit `.bloomery/test-duration-summary.json` (or your configured baseline).
This builds all selected Nix checks and uses `nix build --rebuild` for cache
hits, including Rust and Playwright checks. Use `--check` to limit the scope.

Run `bloomery check --no-write` in CI. First measurements above budget produce
notices in CI. A local write run accepts them, including slow tests added in
the same edit that first measures a check. Commit baseline updates so CI can
enforce subsequent regressions and new slow tests. Repeating initialization
keeps existing limits in force.

## Budgeting Nix evaluation

Set `checks.evalCost.enable = true`, run `bloomery check --init-eval-costs`
on each system and commit `.bloomery/eval-cost-summary.json`. This file is
independent of build durations because evaluation can regress without changing
a derivation. First measurements grandfather existing excesses per check.
Use `--no-write` in CI to report first excesses without accepting them.
Repeated initialization refreshes measurements and enforces existing budgets.

The defaults are `thunks = 2000000`, `allocatedBytes = 268435456` (256 MiB)
and `regressionPercent = 10`. Each accepted excess may grow by that percentage
until it meets its limit, which retires the allowance. CPU is diagnostic only.
Use `bloomery check timings` to see the uncached plan total and the largest
project checks by allocation. Use `check details fN` for remediation.

A cold profile adds one uncached Nix evaluation for the selected plan, one
shared evaluation and one per selected project check per system. The shared
projection forces the first selected generated check when available. Subtracting it
from each isolated projection discounts common workspace and nixpkgs work.
Work shared only among project checks can appear in several estimates.
A project-only selection subtracts discovery alone, so it can include more
shared work. Initialize and refresh with the same selection for comparisons.
Small differences include evaluator and allocator overhead. Negative deltas
are clamped to zero. Totals are measured separately.

Unchanged selections reuse committed measurements after hashing `*.nix` and
`flake.lock` files outside VCS, target, node_modules and .direnv directories.
A new selection needs a fresh plan total. Force a refresh for Nix upgrades,
imported data or changes behind directory symlinks. Older Bloomery flakes
need an updated catalog with project check names. Plain flakes treat all
non-formatter checks as project checks.

## Consumer API

Bloomery exposes a single constructor, `bloomery.mkFlake`. It reads every build
setting from a required `.bloomery/config.toml` at the workspace root.

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    bloomery.url = "github:actionable-work/bloomery";
  };

  outputs = { nixpkgs, bloomery, ... }:
    bloomery.mkFlake {
      inherit nixpkgs;
      root = ./.;
    };
}
```

`mkFlake` accepts `nixpkgs`, `root`, an optional `systems` list, an optional
`overrides` set, an optional `extraFormatters` set, an optional `extraOutputs`
callback, an optional `billets` callback, and an optional `self`. It does not
accept workspace options as arguments.

```toml bloomery-config
# .bloomery/config.toml (required)
version = 3

[build]
libPackages = false
devPackages = true
profileName = "release"
unify = true

[build.toolchain]
linker = "lld"

[build.profile.release]
optLevel = 3
lto = "thin"
codegenUnits = 1

[build.flags]
doc = ["-Dwarnings"]

[devShell]
enable = true

[checks]
enable = true

[checks.packages]
enable = true
```

Package-valued settings are nixpkgs attribute paths; path-valued settings are
relative to the workspace root. The full table reference is in the
[API documentation](./packages/rust/libs/docs/content/src/docs/api.md).

`mkFlake` generates `packages`, `apps`, `checks`, `formatter`, and `devShells`
across the selected systems (`x86_64-linux`, `aarch64-linux`, and
`aarch64-darwin` by default). The `formatter` output is a `treefmt` wrapper
built from the `[formatters]` table, which enables and orders Bloomery's
built-in formatters (including `toml-sort`) and any formatters supplied through
`extraFormatters`.

Bloomery lock version 5 records member manifest hashes and the exact directory
of each Git dependency (`git-subdir`, with `.` for the checkout root). Bloomery
checks the package name there and applies the default source selection, excluding
nested members. After upgrading, even from an earlier v5 lock with Git dependencies,
run `bloomery sync` with the updated CLI and commit the regenerated locks.
If evaluation reports `<member> manifest changed since bloomery.lock was generated`,
rerun sync even if Cargo left `Cargo.lock` unchanged. Edition, target, feature
and dependency settings can all affect locked metadata.

For `#![doc = include_str!("../README.md")]`, set `readme = "README.md"`
under `[package]`. Default sources include an explicitly named crate-local
README. Other crate-root prose requires an explicit fileset. Use regular
files under `src/` or supply an explicit `src` override for symlinked trees.

Default member builds regenerate `Cargo.toml` without dev dependencies,
tests, examples or benches. Tests and unused dependency checks keep the
original file. Doctests still link their resolved dev dependencies.
Library builds omit `src/main.rs`, `src/bin/` and separate binary entrypoints.
Bloomery compiles build scripts with their sibling Rust modules, then runs
them against the selected crate tree. Even a binary edit can rerun a script
and invalidate its library. Bloomery ignores `rerun-if-changed` hints.

If a library includes binary sources, a script needs other compile-time
files, or code reads the original manifest bytes, supply an explicit
`fileset` or `src` override that includes those inputs.

Synchronize locks from a workspace with the Bloomery CLI package, for example
`nix run github:actionable-work/bloomery#bloomery-wrapped -- sync`. `bloomery sync`
reconciles `Cargo.lock` and writes `bloomery.lock` in the root and each Cargo
workspace reached recursively through `[flakes.<name>].path`. Use
`bloomery sync --update` to upgrade Nix inputs and Rust dependencies across
the same tree. `--update=nix` and `--update=rust` select one ecosystem. Sync
requires `.bloomery/config.toml` in the invocation root. The `check`, `review`,
and `sync` commands share `--json` for machine-readable output; human terminal
output is colorized automatically and honors `NO_COLOR`. `bloomery config
document` annotates configured keys with the schema catalog documentation
without changing values or adding absent keys.

The [public static discovery library](packages/rust/libs/shared/scanning/README.md)
accepts virtual or filesystem source trees with explicit scanner configuration.
It returns syntactic references and test bindings without executing checks.
The [static specification loader](packages/rust/libs/shared/workspace/README.md)
uses the same tree adapters to discover specs directly from repository files.
The [versioned static report API](packages/rust/libs/shared/check/README.md)
combines these facts with canonical input identities and explicit completeness.
Its CLI adapter is `bloomery --json spec trace --report`.

### Per-Crate Overrides

Overrides carry arbitrary Nix values, so they stay in Nix. Pass them through the
`overrides` argument or place an `overrides.nix` file next to any workspace
member's `Cargo.toml`:

```nix
bloomery.mkFlake {
  inherit nixpkgs;
  root = ./.;
  overrides.openssl-sys = {
    nativeBuildInputs = [ pkgs.pkg-config ];
    buildInputs = [ pkgs.openssl ];
    rustcFlags = [ "-Ctarget-cpu=native" ];
    env = { CUSTOM_ASSETS = "./assets"; };
  };
}
```

```nix
# crates/my-app/overrides.nix
{ pkgs, lib, ... }: {
  fileset = lib.fileset.unions [
    ./src
    ./Cargo.toml
    ./templates
    ./assets
  ];
  nativeBuildInputs = [ pkgs.pkg-config ];
  buildInputs = [ pkgs.openssl ];
}
```

---

## Workspace Outputs

`mkFlake` returns, per selected system:

- `packages`: Derivations for workspace member binaries, plus optional library and dev outputs, and `default` when a binary exists.
- `apps`: Runnable app specifications for binaries, optional dev binaries, documentation, and `default` when a binary exists.
- `checks`: Independent CI derivations (`crate:test`, `crate:clippy`, `crate:doc`, `crate:doctest`, `crate:bin`, `crate:lib`, and `workspace:lock`). They do not include a recursive `bloomery:check` output; invoke `bloomery check` directly for static validation and orchestration.
- `devShell`: Preconfigured development shell with rustc, clippy, cargo, nix-fast-build, the Bloomery CLI, and lld (null when disabled).
- `crates`: DAG attribute set of all built `.rlib` crates.
- `lock`: Parsed lockfile representation.
- `config`: Evaluated and type-checked options.

---

## Test Workspaces (Setup Styles)

Every supported setup style is verified by an isolated sub-flake in CI:

| Workspace | Setup Style | Description |
|---|---|---|
| [`tests/basic-workspace`](./tests/basic-workspace) | Config-driven `mkFlake` | Common five-member workspace layout with `build.rs`, unit tests, doctests, and crates.io dependencies |
| [`tests/axum-workspace`](./tests/axum-workspace) | Config-driven `mkFlake` | Axum webserver and CLI, including server asset packaging |
| [`tests/single-crate-workspace`](./tests/single-crate-workspace) | Nix `overrides` argument | Single-crate workspace exercising the `overrides` argument |
| [`tests/flake-parts-workspace`](./tests/flake-parts-workspace) | Internal flake-parts module | Exercises the internal flake-parts module directly; the public API is `mkFlake` |
| [`tests/edge-cases-workspace`](./tests/edge-cases-workspace) | Config-driven `mkFlake` | Root package, glob members, excluded crates, build cfgs, integration tests, and multiple binary layouts |
| [`tests/overrides-workspace`](./tests/overrides-workspace) | Multi-Crate Overrides | Validates colocated member overrides and flake-level overrides merging in a multi-crate workspace |
| [`tests/topcoat-assets-workspace`](./tests/topcoat-assets-workspace) | Config-driven `mkFlake` | Topcoat asset bundling with a build-script Tailwind stylesheet and same-named assets from two crates |
| [`tests/template-basic`](./tests/template-basic) | Rendered `basic` template | Builds the Bloomery checks generated for the default template |
| [`tests/template-axum`](./tests/template-axum) | Rendered `axum` template | Builds the Bloomery checks generated for the Axum template |
| [`tests/template-topcoat`](./tests/template-topcoat) | Rendered `topcoat` template | Builds the Bloomery checks generated for the Topcoat template |

The root flake includes all three rendered template workspaces in its checks.
Run `nix flake check` or `bloomery check` to build their generated workspace
checks along with the repository's own checks. A source test verifies the
fixtures still match their templates after project-name substitution.
