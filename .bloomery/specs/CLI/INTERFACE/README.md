---
id: INTERFACE
name: Bloomery CLI Interface
tagline: Define the user-visible command syntax and options for the bloomery executable.
description: |
  The interface feature specifies the command tree, invocation root, shared
  flake-presence preflight, flags, human presentation grammar, and machine
  output contracts exposed by `bloomery`. Command behavior is specified
  separately by the SKILL, CHECK, BUILD, DISK, REVIEW, SYNC, SPEC, and CONFIG features.
---

# CLI Interface

This feature is the source of truth for the syntax exposed by the `bloomery`
executable. It covers command names, option names, accepted values, defaults,
and how the target repository root is selected.

## Design documents

- [Commands and invocation](design/commands.md)
- [Flags and option values](design/flags.md)
- [Workspace write policy](design/no-write.md)
- [Human output presentation](design/presentation.md)
- [Human and machine-readable output](design/output.md)

## Responsibilities

- Expose `skill export`, `init`, `check`, its `list`/`failures`/`details` commands, `build`,
  `disk` with
  its `tree` command, `review`, `sync`, `spec` with its
  `list`/`show`/`add`/`set`/`remove`/`trace`/`candidates`
  commands, `config` with its `get`/`set`/`unset`/`list`/`upgrade`/`document`
  commands, and parser-generated help.
- Resolve the repository root from the process's current working directory.
- Require a root `flake.nix` before every application command except `skill`, the
  workspace-bootstrap `init` command and the flake-exempt, warning `config`
  command; parser help and version output is exempt from the preflight.
- Require `.bloomery/config.toml` for repository commands while exempting parser
  help, `skill`, `init`, and flake-exempt `config`, whose mutating commands create a
  missing file with a warning.
- Specify shared `--json`, `--color`, `--no-write`, check selection/execution/retrieval
  options, build package/system selection, command-specific
  `sync --update`, `disk --system`, `spec list` filters, `config --prefix`/`config
  --dry-run`/`config
  --diff`, and `init
  --template`/`init --force` values.
- Define one human presentation grammar with a shared tree language, status
  vocabulary, semantic color palette, notice streams, and closing summary.
- Define one JSON envelope carrying the command, operation, status, result,
  optional warnings, and structured errors for every application command.
- Define terminal color eligibility and explicit `--color` selection.
- Keep command syntax distinct from init, check, build, disk, review, sync,
  spec, and config semantics.
