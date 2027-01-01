# bloomery

A pure Nix library for building Rust applications and workspaces directly from `Cargo.lock` and `rustc`, completely bypassing Cargo during builds. The Bloomery CLI separately provides `bloomery sync` to reconcile lockfiles before evaluation.

Inspired by `oxalica/nocargo`, this flake:
- **Direct `Cargo.lock` parsing**: Reads package versions and dependency trees purely in Nix using `builtins.fromTOML` (no external code generation).
- **Zero Git index inputs**: Eliminates the multi-gigabyte `crates.io-index` git repository input entirely.
- **Isolated resolution via `bloomery.lock`**: The `bloomery sync` CLI generates a static, lightweight lock manifest pinning active features and dependencies and external target metadata for evaluation without Cargo.
- **Direct source fetching with zero IFD**: Downloads crates.io dependencies via `pkgs.fetchurl` using the SHA-256 checksums already recorded in `Cargo.lock`.
- **Pure `rustc` compiler driver**:
  - Compiles `.rlib` dependencies and `proc-macro` crates independently.
  - Automatically compiles and executes build scripts (`build.rs`), capturing generated environment variables, `cargo:rustc-cfg`, and native library link search paths.
  - Links rlib dependencies and workspace binaries using `rustc --crate-type bin` with default high-performance linkers (`lld` on Linux).
- **Checks without cargo**: Generates independent CI checks for unit tests (`rustc --test`), clippy (`clippy-driver`), documentation (`rustdoc`), doctests (`rustdoc --test`), package builds, and lock validation. Run `bloomery check` separately to combine static specification validation with the selected Nix checks; generated checks never invoke the top-level runner recursively.
- **Built-in DevShell & Apps**: Every workspace automatically generates a development shell (with `rustc`, `cargo`, `clippy`, the Bloomery CLI, direnv support) and runnable apps for its binaries and documentation.

---

## Workspaces without Rust

Run `bloomery init my-project --template nix` to start with a Nix flake,
specifications and a traced example check. In the project directory run
`nix develop path:. --command bloomery check` to format files, validate
specifications and run general static checks and Nix checks.

Each flake opts into Rust by having a root `Cargo.toml`. Without one,
`bloomery sync` skips Cargo and both Rust lockfiles. It still visits
configured sub-flakes, and `bloomery sync --update=nix` updates Nix inputs.
The CLI requires `build.cargoToml` to point to the flake root’s `Cargo.toml`.
Once you add a root
package or workspace manifest and its sources, run the usual
`nix develop path:. --command bloomery sync` to generate `Cargo.lock` and
`bloomery.lock`. Rust checks activate automatically.

For workspaces with a root package, code-health summaries now use
`Cargo.toml` and `.` as keys in place of Nix store paths. The next check
treats the root crate as new. Review the updated summary before committing it.

## Rust release policy

`bloomery sync --update rust` accepts releases published by UTC midnight
seven days ago. Already locked recent versions stay in place. Review the
current, newest and eligible versions in the output or in JSON
`result.held_back`. Use `--cooldown 48h`, `--cooldown 0` or an absolute
`--cutoff 2026-01-01T00:00:00Z` for one run. Configure `sync.cooldownDays`
and `sync.cooldownExempt` for persistent changes. Git, path and Nix inputs
are outside the cooldown.

Run `bloomery sync` to refresh crates.io publish times and yank status in
`bloomery.lock` version 7. Templates enable `checks.yanked.enable`. Existing
configs can opt in with `bloomery config upgrade`. The check uses the last
snapshot offline. Document any exception under `[checks.yanked.exceptions]`
with an exact key and reason such as `"example@1.2.3" = "Waiting for upstream fix"`.

## RustSec vulnerability checks

Add a non-flake input to your flake and pass its source to `mkFlake`.

```nix
inputs.rustsec = {
  url = "github:RustSec/advisory-db";
  flake = false;
};
outputs = { nixpkgs, bloomery, rustsec, ... }:
  bloomery.mkFlake {
    inherit nixpkgs;
    root = ./.;
    rustsecAdvisoryDb = rustsec.outPath;
  };
```

Set `checks.vulnerabilities.enable = true` in `.bloomery/config.toml`.
Run `nix flake lock` to pin the input and `nix flake update rustsec` to refresh
it. Review and commit `flake.lock`. Run `bloomery check --check '*:vulnerabilities'`
after each refresh. Checks use the pinned database offline.

A denied advisory fails the affected member's check. For example,

```text
app-1.0.0 policy finding: crate-a-1.2.2 RUSTSEC-2024-1001: crate-a memory safety issue
  path: app (1.0.0) -> crate-a (1.2.2)
```

Informational advisories warn by default. Configure categories under
`checks.vulnerabilities.informational` with `warn`, `deny` or `ignore`.
Withdrawn records and toolchain advisories do not match crates.io dependencies.
Findings cover all platforms and functions, including those outside the build target.

## Check progress

Failure logs now appear in CI job output by default. In public CI, use
`bloomery check --no-failure-details` to avoid publishing sensitive logs.
A failed text summary includes details when `CI` is nonempty except for
`0` or `false` (case-insensitive). Use `bloomery check --failure-details`
locally. JSON and exit codes are unchanged.

The first 20 failures each show up to 400 display lines and 64 KiB,
keeping the newest lines. Set positive integers `failureDetailsLimit`,
`failureDetailsLines` and `failureDetailsBytes` under `[checks]` in
`.bloomery/config.toml`. Override them for one run with
`--failure-details-limit`, `--failure-details-lines` and
`--failure-details-bytes`.
Follow truncation hints while the runner still has the retained cache.

In CI, with redirected stderr or with `TERM=dumb`, `bloomery check` prints
plain progress to stderr at each stage, every 30 seconds and at completion.
Set `BLOOMERY_PROGRESS_INTERVAL` to whole seconds or `0` to silence these lines.
Interactive terminals keep the live status line. `--json` suppresses both modes.

## Uploading check outputs to a binary cache

To enable uploads, set the client command in `.bloomery/config.toml` and
configure credentials on the machine. For example, with a client that reads
one store path per line from standard input, use

```toml
[cache]
push = ["cache-client", "push", "--stdin"]
```

For a client that takes paths as arguments, use

```toml
[cache]
push = ["nix", "copy", "--to", "file:///var/cache/nix-exports"]
paths = "args"
```

Bloomery runs the argv directly in the workspace without a shell.
`paths = "stdin"` is the default. Argument mode appends up to 128 paths per
invocation. Set `BLOOMERY_PUSH=0` to disable uploads on your machine or in CI.
Use `BLOOMERY_PUSH='["other-client","upload"]'` to replace the command while
keeping the delivery mode. Review project commands and cache destinations
before running checks with upload credentials.

After a passing or failing check, including `--no-write`, Bloomery prints
the summary and starts a background worker. The command returns without
waiting for path discovery or uploads. The worker sends
each available check and recursive build dependency output once if Nix
marks it locally built (`ultimate`) or it has no signatures. This includes
unsigned remote builds. A signature from any key in Nix’s
`trusted-public-keys` always excludes the path. Checks skipped by output
cutoff contribute no roots. Static-only runs skip uploads silently.

Discovery and all client invocations share a two-minute deadline. Timeout
or interruption stops discovery or kills the client process group.
Bloomery prints the path to the run’s private `logs/cache-push.log` on
stderr. The worker records the result there, including a skip notice for
a missing client or the exit status and up to 320 bytes of client stderr
on failure. It discards client stdout. Upload failures leave the check
result unchanged. Uploads are best effort. Stopping the host or tearing
down a CI runner can interrupt a worker before delivery finishes.

## Upgrading to the unreleased version

**New check for committed files.** Full `bloomery check` runs now gate
`Cargo.lock`, `flake.lock`, `bloomery.lock` and reviewed summaries on total
and per-entry sizes. Unreachable flake nodes also fail. Upgrade the config
first with `bloomery config upgrade`, then run `bloomery sync`. For Cargo
failures review dependency and source changes. For stale Nix inputs remove
unused declarations and regenerate the lock. See the
[limits and recovery instructions](docs/summary-formats.md#committed-file-sizes).

Downstream workspaces with evaluation budgets enabled inherit the new defaults
automatically. Local checks warn about completed findings and stop unfinished
profiling when checks finish. Each completed sample carries over to the next run.
Any nonempty `CI` value except `0` or `false` (case-insensitive) enables enforcement.
CI systems that leave `CI` unset must pass `bloomery check --eval-costs=enforce`.
Use `--eval-costs=report` for background warnings or `--eval-costs=off` to skip profiling.

The new cache key requires a one-time remeasurement. On first use Bloomery
deletes the old workspace cache (`runs/evaluation-cache.json`) and preserves
reviewed allowances. Samples expire after 30 days without use.

1. Run `bloomery sync` with the updated CLI and commit the regenerated locks.
   Missing external target metadata now stops evaluation even when Cargo.lock
   is unchanged. If the workspace cannot evaluate, use a standalone CLI.
2. Fix scripts that exit unsuccessfully or emit `cargo::error`. Their stderr
   is in the build log. Declare required tools and inputs in `overrides.nix`.
   Rename dependency assets that collide at the same relative path with
   different content or types. Identical files still merge.
3. Isolate shared test state. Playwright now runs files concurrently using
   one worker per build core (up to four). Set `workers = 1;` in
   `playwrightTest` to serialize them. Rust integration binaries also run in
   parallel. Use `test.parallelIntegrationTests = false;` in the member's
   `overrides.nix` to serialize execution. Investigate hangs before changing
   the new 900-second per-binary deadline via `test.timeoutSeconds`.
4. Preview `bloomery config upgrade --dry-run` before applying recommendations.
   Templates and upgrades enable slow-wait detection and both budgets below.
   Omitted switches stay off. With `checks.slowTests.enable`, the
   `static:slow-tests` check rejects literal Rust sleeps and Playwright
   timers at or above 1000 ms by default. Prefer a controlled clock or a
   condition wait. For a timing contract use
   `#[cfg_attr(any(), bloomery(slow = "Measures timer drift"))]` or
   `tag: ['@bloomery:slow Measures timer drift']`.
5. Initialize both budgets before editing tests. Bloomery itself commits
   both summaries, including Playwright measurements.
6. Expect one full rebuild. Library derivations are no longer named after the
   workspace member that resolves them, so members that resolve a dependency
   identically now share one build, and store path names change.

## Inspecting a run

Use `bloomery check timings` for build and evaluation costs, add `--tests`
for individual Rust and Playwright cases or `--binaries` for Rust binaries
and Playwright suites. Select an older run with `--run RUN`. Cached
derivations produce no new build times.

Review local pass/fail pairs with `bloomery check flakes`. Try
`bloomery check flakes --repeat 8 --check '*:my-crate:test'` and replay
a failure with `--repeat 1 --seed 3` and the same selector, substituting
the reported seed. Set `checks.soak` for extra passes of freshly built
Rust binaries (default zero).

Preview the agent guides, including `bloomery-testing` for deterministic
tests and `bloomery-workspace` for crate boundaries, with
`bloomery skill export` or install with `bloomery skill export --out .agents/skills`.

## Adopting test duration budgets

Set `checks.testDuration.enable = true` in `.bloomery/config.toml`. Before
editing tests, run `bloomery check --init-durations` on each CI system and
commit `.bloomery/test-duration-summary.toml` (or your configured baseline).
This builds all selected Nix checks and uses `nix build --rebuild` for cache
hits, including Rust and Playwright checks. Use `--check` to limit the scope.

Run `bloomery check --no-write` in CI. First measurements above budget produce
notices in CI. A local write run accepts them, including slow tests added in
the same edit that first measures a check. Commit baseline updates so CI can
enforce subsequent regressions and new slow tests. Repeating initialization
keeps existing limits in force.

Defaults allow 5 s per Rust test, 15 s per Rust binary, 10 s per browser
test and 180 s per derivation including compilation. After adoption, the
reference is the larger of the configured limit and accepted time. A finding
requires exceeding it by more than the larger of `regressionPercent` (50%)
and `regressionMs` (2000 ms). Meeting the limit retires the allowance.
Inspect findings with
`bloomery check details f1 --run RUN`. Reduce fixtures, share setup or
split independent cases. A justified slow-test exception exempts only
the individual case. Aggregate budgets still apply.

## Upgrading reviewed summaries

Run `bloomery config upgrade --dry-run`, then `bloomery config upgrade` with
the new CLI. Review the format 4 config and the replacements for the JSON
files in `.bloomery/`. Commit `code-health-summary.toml`,
`eval-cost-summary.toml` and `test-duration-summary.toml` together with the
config, compact `bloomery.lock` and JSON deletions. Custom baseline paths keep their directory and
stem. Resolve disagreements between coexisting files before retrying.
Run `bloomery check` to verify the migrated decisions. See the
[committed file sizes and limits](docs/summary-formats.md#committed-file-sizes).

## Budgeting Nix evaluation

Set `checks.evalCost.enable = true`, run `bloomery check --init-eval-costs`
on each system and commit `.bloomery/eval-cost-summary.toml`. This file is
independent of build durations because evaluation can regress without changing
a derivation. Only initialization accepts missing excesses.
Override the environment with `--eval-costs=report` for background warnings,
`--eval-costs=off` to skip profiling or `--eval-costs=enforce` to wait and fail
on excesses. Initialization always waits for fresh measurements.
Repeated initialization refreshes measurements and enforces existing budgets.

The defaults are `thunks = 2000000`, `allocatedBytes = 268435456` (256 MiB)
and `regressionPercent = 10`. Each accepted excess may grow by that percentage
until explicitly reviewed. CPU is diagnostic only.
Use `bloomery check timings` to see the uncached plan total and the largest
project checks by allocation. Use `check details fN` for remediation.

A cold profile adds one uncached Nix evaluation for the selected plan, one
shared evaluation and one per selected project check per system. The shared
projection evaluates check names, the workspace's resolved Rust compiler and
its optional formatter. Plain flakes and older catalogs share discovery alone.
Every selection subtracts the same baseline, including project-only runs.
Work shared only among project checks can appear in several estimates.
Small differences include evaluator and allocator overhead. Negative deltas
are clamped to zero. Totals are measured separately.

A changed projection triggers fresh measurements. Expect a one-time shift in recorded marginals.
The old anchor absorbed shared work such as evaluating the workspace crate
graph. That work now counts toward each project check that uses it, typically
adding tens of thousands of thunks and a few MB per check.

Bloomery keys samples by workspace path, Nix version, system and projection.
It hashes `*.nix`, `flake.lock`, `.bloomery/config.toml`, `Cargo.toml`, `Cargo.lock`
and `bloomery.lock` outside Git, jj, target, node_modules and .direnv directories.
A new selection needs a fresh plan total. Force a refresh for changes to other
imported data or files behind directory symlinks. Older Bloomery flakes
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
callback, an optional `billets` callback, an optional `rustsecAdvisoryDb` path, and an optional `self`. It does not
accept workspace options as arguments.

```toml bloomery-config
# .bloomery/config.toml (required)
version = 4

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

Bloomery lock version 5 records local package manifest hashes and the exact
directory of each Git dependency (`git-subdir`, with `.` for the checkout root).
After upgrading, run `bloomery sync` and commit the regenerated locks, even
for earlier v5 locks. Git builds use the entire pinned package subtree,
including README files, symlinks and build inputs such as `proto/`, except
nested members, `target/` and `.git`. Keep links within that subtree.
Use `overrides.<name>.src` or `fileset` to replace the selection.

Edition, target, feature and dependency edits can invalidate metadata even
when `Cargo.lock` stays unchanged. A stale manifest fails `bloomery check`
through the `workspace:lock` check and blocks member builds. By default,
run `nix develop . --command bloomery sync` to recover. Only strict mode
(`checks.throwOnOutOfDate` in Nix, `checks.lockFreshness.enable` in TOML)
rejects stale manifests at evaluation. In strict mode use a standalone CLI.

For workspace members using `#![doc = include_str!("../README.md")]`, set
`readme = "README.md"` under `[package]`. Other crate-root prose requires
an explicit fileset. Use regular files under a member’s `src/` or supply
an explicit `src` override for symlinked trees.

Default member builds regenerate `Cargo.toml` without dev dependencies,
tests, examples or benches. Tests and unused dependency checks keep the
original file. Doctests still link their resolved dev dependencies.
Library builds omit `src/main.rs`, `src/bin/` and separate binary entrypoints.
Bloomery compiles build scripts with their sibling Rust modules, then runs
them against the selected crate tree. Even a binary edit can rerun a script
and invalidate its library. Bloomery ignores `rerun-if-changed` hints.

For `include!("src/cli.rs")`, `#[path]` modules or embedded data in
`build.rs`, add crate-relative compile inputs in the Nix overrides.

```nix
overrides.my-crate.buildScript.extraSources = [ "src/cli.rs" "schema.json" ];
```

This keeps the projected manifest and library selection intact. If a library
includes binary sources or code reads the original manifest bytes, supply
an explicit `fileset` or `src` override that includes those inputs.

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

For CI jobs running `bloomery sync --update` or `--update=nix`, expose a
GitHub token as a step environment variable, for example
`GITHUB_TOKEN: ${{ github.token }}` in a GitHub Actions `env` block.
Bloomery uses `GH_TOKEN` if `GITHUB_TOKEN` is empty or unset. It appends the
GitHub access token to the existing `NIX_CONFIG` only for `nix flake update`
using `extra-access-tokens` and redacts it from captured output. Existing
Nix tokens take precedence. This lets Nix resolve `github:` inputs
without sharing the runner IP's anonymous API quota.

For Git dependencies, specify a branch or tag when possible. Bloomery fetches
the locked commit through that ref or the default branch for unqualified
sources. Branch and tag pins require the server to allow fetching the
locked commit by SHA. GitHub and GitLab support this. For self-hosted
servers that reject such fetches, replace `branch` or `tag` in Cargo.toml
with `rev = "<full commit SHA>"` and run `bloomery sync`. Bloomery uses
`allRefs = true` for these pins so Nix can find the commit on any ref.

The docs use system fonts and link directly to GitHub. Loading a page
requires no external font service or GitHub API access.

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

With the default member selection, put public API tests in `tests/`.
For private tests in `#[cfg(test)] mod tests;`, a crate-local override of
`{testOnlyFileset = ./src/tests.rs;}` keeps edits to that module out of
production builds. Use `test.fileset` for extra fixtures. The
[test isolation guide](packages/rust/libs/docs/content/src/docs/overrides.md#keep-rust-test-edits-local)
shows how to check the effect on a consuming package.
Bloomery's own [check command](packages/rust/libs/cli/check-command/overrides.nix)
selects both private test modules and their helpers alongside the crate's
test environment.

Use a custom `fileset` when the crate needs a complete replacement for
the default selection. Include every required input, including tests.

```nix
# crates/my-app/overrides.nix
{ pkgs, lib, ... }: {
  fileset = lib.fileset.unions [
    ./src
    ./Cargo.toml
    ./templates
    ./assets
    ./tests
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
- `devShell`: Preconfigured development shell with rustc, clippy, cargo, the Bloomery CLI, and the selected linker (null when disabled).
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
| [`tests/template-nix`](./tests/template-nix) | Rendered `nix` template | Builds formatting and a traced Nix check without Cargo |
| [`tests/template-basic`](./tests/template-basic) | Rendered `basic` template | Builds the Bloomery checks generated for the default template |
| [`tests/template-axum`](./tests/template-axum) | Rendered `axum` template | Builds the Bloomery checks generated for the Axum template |
| [`tests/template-topcoat`](./tests/template-topcoat) | Rendered `topcoat` template | Builds the Bloomery checks generated for the Topcoat template |

The root flake includes all four rendered template workspaces in its checks.
Run `nix flake check` or `bloomery check` to build their generated workspace
checks along with the repository's own checks. A source test verifies the
fixtures still match their templates after project-name substitution.
