---
name: bloomery-checks
description: Use when verifying a Bloomery workspace, investigating failed checks or reviewing code health changes.
---

# Verify a change

Run from the directory containing `flake.nix` and `.bloomery/config.toml`.
Use `bloomery check list` to find check IDs. For a focused run, copy an ID or
quote a glob as in `bloomery check --check '*:test'`. Repeat the selector to
include more checks. Finish with `bloomery check`. Cargo tests alone miss
Bloomery's static validation and Nix checks.

Keep sources stable during a run. The default run formats files first.
Use `bloomery check --no-write` to verify without changing project files.

In CI, with redirected stderr or with `TERM=dumb`, `bloomery check` prints
plain progress to stderr at each stage, every 30 seconds and at completion.
Set `BLOOMERY_PROGRESS_INTERVAL` to whole seconds or `0` to silence these lines.
Interactive terminals keep the live status line. `bloomery check --json` suppresses both modes.

## Investigate a run

Keep the printed run ID. Substitute it for RUN and use the actual failure ID
in place of f1. Omitting the run selects the latest completed run.

1. Find failure IDs with `bloomery check failures --run RUN`.
2. Read the diagnostic and logs with `bloomery check details f1 --run RUN`.
   Page through longer logs with `bloomery check details f1 --run RUN --offset 0 --limit 40`.
3. Inspect scores and deltas with `bloomery check health --run RUN`.

A complete selected health measurement in write mode rewrites the baseline
at `checks.codeHealth.baseline` even if checks fail. Review the original
deltas before rerunning. A rerun can compare against the rewritten baseline
and hide a regression. Fix regressions and review the diff. Include the
intended baseline change in the commit when committing the work.
Use `bloomery check health update --run RUN` only to explicitly save a fresh
retained measurement, for example after read-only verification.
