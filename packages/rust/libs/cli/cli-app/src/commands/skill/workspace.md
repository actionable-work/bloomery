---
name: bloomery-workspace
description: Use when isolating Rust test inputs or changing Bloomery dependencies, crate layout, generated locks or workspace configuration.
---

# Maintain a Bloomery workspace

Work from the flake root. Review `.bloomery/config.toml` and any configured
sub-flakes before making changes.

## Limit rebuilds

Give each small crate one responsibility so edits rebuild fewer consumers.
Keep binaries thin. Pass arguments to a library and return its exit status
so tests can exercise behavior without starting a process.

Near a code health limit, extract a cohesive responsibility with its tests
into a private crate. Near a blast radius limit, follow the dependency path
reported by `static:blast-radius`. Move specialized code out of widely used
libraries and let only its callers depend on it. For example, keep a printer out
of the library defining the data it prints. Raise the blast radius
baseline only for an intended new dependency edge after reviewing its
transitive consumers.

## Reconcile locks

After editing Cargo manifests, dependencies, features or workspace members,
run `bloomery sync`. It reconciles `Cargo.lock` while preserving locked versions
where possible, then derives `bloomery.lock` from resolved Cargo metadata.
Regenerate both files through sync. Review and commit intended generated
changes with the manifests. A check does not repair stale locks.

Sync descends into configured sub-flakes. Only request upgrades when intended.
Use `bloomery sync --update=rust` for Rust dependencies within manifest
constraints, `bloomery sync --update=nix` for flake inputs or
`bloomery sync --update` for both. Review affected `flake.lock` files too.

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
enter `nix develop` and run `bloomery sync` to recover. Only strict mode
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

Version 6 adds `published` and `yanked` for crates.io packages. Run `bloomery sync`
to refresh version 5 locks before enabling `checks.yanked.enable`.

Review `sync` before upgrading Rust dependencies. Set `sync.cooldownDays`
(default 7) and list urgent package names in `sync.cooldownExempt`. For one
run use `bloomery sync --update rust --cooldown 24h` or
`bloomery sync --update rust --cutoff 2026-01-01T00:00:00Z`. Zero disables
the age limit. The default deadline is UTC midnight minus the configured
age. Inspect `held_back` in JSON for recent locks and skipped updates.

## Keep test edits local

For a local member with default sources, choose by what the test needs.

- For **public APIs**, put related cases in `tests/behavior.rs` and helpers
  in `tests/common/mod.rs`. Default production builds omit `tests/`.
- For **private access**, keep `#[cfg(test)] mod tests;` next to the code and
  move the cases into `src/tests.rs`. Inline tests still change a production
  input. In the member's `overrides.nix` set `{testOnlyFileset = ./src/tests.rs;}`.
- For **extra fixtures**, add `test.fileset = ./fixtures;` to the override for
  data outside the default selection. This adds test inputs. It cannot remove
  production inputs.

For a private module with helpers under `src/tests/` and extra fixture
data in `fixtures/`, combine the two options.

```nix
{lib}: {
  testOnlyFileset = lib.fileset.unions [./src/tests.rs ./src/tests];
  test.fileset = ./fixtures;
}
```

Use `testOnlyFileset` only for files that production code, macros and build
scripts never read. A custom `src` or `fileset` owns its whole selection and
cannot use this option. Check for broad source paths in `test.env` and custom
checks that could pull the files back into other builds.

Take the baseline after installing the override. Compare the Nix `drvPath` of
`<crate>:test` and a consuming production package before and after editing
just one test. The test should change and the package should stay identical.
The crate's `:unused-dependencies` check can also change. Run
`bloomery check --check '*:my-crate:test'` with the real crate name.

## Change configuration

Discover keys with `bloomery config list` and inspect one with
`bloomery config get KEY`. Use `bloomery config set KEY VALUE` for a typed
change. Quote values as needed for the shell.

For older formats, preview migrations and missing recommendations with
`bloomery config upgrade --dry-run`. Use `bloomery config upgrade --diff`
to compare configured values with recommendations. Apply migrations with
`bloomery config upgrade` instead of bumping the version by hand. Review
newly enabled checks and other defaults, then run `bloomery check`.

## Start and inspect a project

Use `bloomery help init` for options and `bloomery init my-app` for a new workspace. Preview the guides
with `bloomery skill export` anywhere. Install with
`bloomery skill export --out .agents/skills`. Review local changes before
`bloomery skill export --out .agents/skills --force` replaces skill files.

Run `bloomery build` for production packages. If evaluation reports missing
external target metadata, regenerate the lock with `bloomery sync` even if
Cargo.lock is unchanged. A nonzero build script exit fails the build.
Read its stderr and fix the script or supply missing sandbox inputs.
Rename conflicting dependency assets before the binary merge. Inspect
store costs with `bloomery disk` and drill down with `bloomery disk tree`.
Operators run the opt-in machine admission service with
`bloomery daemon serve --socket PATH` and inspect its live state read-only
with `bloomery daemon status`; both need no workspace.

## Find the owning table

Use `bloomery config document` to annotate configured keys and
`bloomery config unset KEY` to remove an override. Replace angle brackets
with project names. Check omission behavior before removing a value.

- Start with `build` for members and locks, `build.flags` for compiler
  arguments and `build.toolchain` for tools. Under `build.profile`, select
  `build.profile.dev`, `build.profile.test` or `build.profile.release`.
  Look in `features` for a local index and `devShell` for developer tools.
- Configure subprojects under `flakes` using `flakes.<name>`. For training
  scripts use `optimize` and `optimize.<bin>`. Choose stages with
  `optimize.<bin>.pgo` and `optimize.<bin>.bolt`. Under
  `optimize.<bin>.systems`, set CPU overrides in `optimize.<bin>.systems.<system>`.
- Set formatting policy in `formatters`. Check `formatters.alejandra` and
  `formatters.deadnix` for Nix, `formatters.rustfmt` for Rust,
  `formatters.shellcheck` and `formatters.shfmt` for shell,
  `formatters.taplo` and `formatters.toml-sort` for TOML, and
  `formatters.yamlfmt` for YAML. Extra tools use `formatters.<name>`.

From the Bloomery checkout on an idle Linux host, use
`bloomery bench daemon --checks 6 --mode both NEW_DIR` for a manual comparison.
