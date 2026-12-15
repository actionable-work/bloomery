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
