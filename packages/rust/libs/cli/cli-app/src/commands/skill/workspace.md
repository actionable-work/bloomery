---
name: bloomery-workspace
description: Use when changing Bloomery dependencies, crate layout, generated locks or workspace configuration.
---

# Maintain a Bloomery workspace

Work from the flake root. Review `.bloomery/config.toml` and any configured
sub-flakes before making changes.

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

Use `bloomery help init` for options and `bloomery init my-app` for a new workspace. Preview the four guides
with `bloomery skill export` anywhere. Install with
`bloomery skill export --out .agents/skills`. Review local changes before
`bloomery skill export --out .agents/skills --force` replaces skill files.

Run `bloomery build` for production packages. If evaluation reports missing
external target metadata, regenerate the lock with `bloomery sync` even if
Cargo.lock is unchanged. A nonzero build script exit fails the build.
Read its stderr and fix the script or supply missing sandbox inputs.
Rename conflicting dependency assets before the binary merge. Inspect
store costs with `bloomery disk` and drill down with `bloomery disk tree`.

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
