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

## Change configuration

Discover keys with `bloomery config list` and inspect one with
`bloomery config get KEY`. Use `bloomery config set KEY VALUE` for a typed
change. Quote values as needed for the shell.

For older formats, preview migrations and missing recommendations with
`bloomery config upgrade --dry-run`. Use `bloomery config upgrade --diff`
to compare configured values with recommendations. Apply migrations with
`bloomery config upgrade` instead of bumping the version by hand. Review
newly enabled checks and other defaults, then run `bloomery check`.
