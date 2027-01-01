# Commands and invocation

The `bloomery` executable exposes the application commands and the CLI parser's
built-in help command:

```text
bloomery test-service PACKAGE [--timeout SECONDS] -- COMMAND [ARG]...
bloomery skill export [--out DIR] [--force] [--json]
bloomery init [DIRECTORY] [--template NAME] [--force] [--json]
bloomery check [--check ID_OR_GLOB]... [--system SYSTEM]... [--jobs N] [--fail-fast] [--init-durations] [--init-eval-costs] [--json]
bloomery check list [--check ID_OR_GLOB]... [--system SYSTEM]... [--offset N] [--limit N] [--json]
bloomery check failures [--run RUN] [--offset N] [--limit N] [--json]
bloomery check details FAILURE [--run RUN] [--offset N] [--limit N] [--json]
bloomery check flakes [--offset N] [--limit N] [--json]
bloomery check flakes --repeat N --check GLOB [--seed SEED] [--json]
bloomery check timings [--tests | --binaries] [--run RUN] [--limit N] [--json]
bloomery check health [--run RUN] [--offset N] [--limit N] [--json]
bloomery check health update [--run RUN] [--json]
bloomery build [--package ID_OR_GLOB]... [--system SYSTEM]... [--check] [--json]
bloomery disk [DERIVATION] [--scope SCOPE] [--system SYSTEM]... [--json]
bloomery disk tree [DERIVATION] [--scope SCOPE] [--system SYSTEM]... [--json]
bloomery daemon serve [--socket PATH] [--config PATH]
bloomery daemon status [--socket PATH] [--json]
bloomery review [--json]
bloomery sync [--json] [--update[=nix,rust]]
bloomery spec list [--area AREA] [--feature FEATURE] [--group GROUP] [--json]
bloomery spec show ID [--json]
bloomery spec add ID --title TITLE --ears TOML [--design PATH] [--manual] [--json]
bloomery spec set ID FIELD VALUE [--json]
bloomery spec remove ID [--json]
bloomery spec trace ID... [--json]
bloomery spec trace --report [--rust-cfg JSON] [--json]
bloomery spec candidates [--json]
bloomery config get KEY [--json]
bloomery config set KEY VALUE [--json]
bloomery config unset KEY [--json]
bloomery config list [--prefix KEY] [--json]
bloomery config upgrade [--dry-run | --diff] [--json]
bloomery config document [--json]
bloomery help [COMMAND]
```

The `bloomery` binary delegates to `bloomery-cli-app`.
`bloomery-cli-parser` converts arguments into Clap-independent request types,
and the application library dispatches those requests to command libraries.

## Flake presence preflight

Before command handling, resolve the root from the process's current working
directory and require a `flake.nix` file there. This applies to `check` and its
nested commands, `build`, `disk`, `review`, `sync`, and `spec`. There are five
exemptions. Skill export reads embedded documents without workspace setup. The
workspace-bootstrap `init` command creates the flake and may run in a directory
without one. Parser-generated help and version output is returned without the
preflight. The machine-wide `daemon` commands serve and inspect the admission
daemon and run in any directory without a flake. The `config` command edits
`.bloomery/config.toml` without a flake and emits an advisory warning naming
the missing Bloomery flake instead of failing.

If `flake.nix` is absent for a non-exempt command, stop before command-specific
work and emit a nonzero error with this message:

```text
A Bloomery flake.nix is required; set up a Bloomery flake.nix in the current directory before running this command.
```

With `--json`, emit one structured JSON setup error with the same message. The
preflight checks file presence only; a present flake is handled by each
command's own behavior. No upward workspace search is performed. For `config`,
the missing flake produces a structured warning rather than a setup error, and
the command proceeds. Help and version output is written without inspecting the
flake, so `bloomery --help`, `bloomery help COMMAND`, and `bloomery COMMAND
--help` all succeed where no flake is present.

## Configuration presence

After the flake preflight, require `.bloomery/config.toml` before command
handling for `check`, its nested commands, `build`, `disk`, `review`, `sync`,
and `spec`. Parser help, `skill`, `init`, `daemon` and `config` are exempt. If the file is
 absent, commands requiring configuration stop before command-specific work and emit a
 nonzero `ConfigurationError` naming the missing path. A mutating `config`
 command instead creates the `.bloomery/` directory and an empty configuration
 file, emits an advisory warning naming the created path, and continues; a
 read-only `config` command reports against defaults with the same warning
 without creating anything. With `--json`, non-config commands emit one
 structured error and `config` emits a structured warning. The specs and
 scanner tables are then loaded as described in
 [PARSER/CONFIGURATION](../../../PARSER/CONFIGURATION/design/config-file.md).
 Specification management is auto-detected from the specification tree and can
 be overridden by `specs.enable`; when it is disabled,
 build and check proceed without a specification tree while commands that
 require a requirement model report that management is disabled.

The shared `--no-write` policy is checked after valid argument parsing and
before command preflights or work that could create a workspace file. Thus a
write-required command with `--no-write` returns the write-policy usage error
even when its normal preflight would create a missing config file. Parser help
and version output remain exempt. See the
[workspace write policy](no-write.md).

The `check`, `build`, `disk`, `review`, `sync`, and `spec` commands operate on
the validated root. The
`init` command operates on its target directory instead and requires no
existing configuration. `config` creates configuration on demand and then
edits it, and its `document` subcommand annotates configured keys with the
schema-catalog documentation without changing values. Sync maintains lockfiles
without loading specifications or scanning evidence; config edits the
configuration without loading specifications or scanning evidence; spec applies
read-only record edits without scanning source, while its trace and candidate
commands scan configured source without writing. Build evaluates the workspace flake and
realizes production package derivations without formatting, validating
specifications, or creating result links. Disk evaluates the workspace
flake and queries realized store closures without building, substituting, or
writing. Command
semantics are specified by
[SKILL](../../SKILL/README.md), [INIT](../../INIT/README.md), [CHECK](../../CHECK/README.md),
[BUILD](../../BUILD/README.md),
[DISK](../../DISK/README.md), [REVIEW](../../REVIEW/README.md),
[SYNC](../../SYNC/README.md),
[SPEC](../../SPEC/README.md), and
[CONFIG](../../CONFIG/README.md). Sync is a CLI-only replacement for the Nix
lock app, not a new Nix app. The global `--json`, `--color`, and
`--no-write` flags are available before or after any application subcommand
and its nested commands; see the
[output contract](output.md) and
[presentation grammar](presentation.md). Check without a nested command executes the
selected suite; list discovers checks, failures pages retained failures, and
details seeks within retained failure output. Timings ranks builds, tests
or binaries. Flakes lists local evidence by default. A repeat count and
selector request new seeded Rust builds. Health retrieves retained crate
and workspace scores. A passing write-mode health check initializes absent floors.
Health update explicitly publishes reviewed floors from a retained report. See
[code health](../../CHECK/design/code-health.md#baseline-snapshots). Build
realizes the selected production packages and reports their output store paths.
Retrieval never executes tests or builds. Config commands are specified
separately by [CONFIG](../../CONFIG/README.md).

## Daemon benchmark

`bloomery bench daemon` compares concurrent synthetic checks on Linux.
Reject existing output directories. Refuse overlapping checks and load above
one quarter of available cores unless forced. Use fresh derivations for each
check and a private socket for coordinated runs. Record elapsed times, CPU
utilization, CPU and I/O pressure and sampled queue delay in TOML.
Warm shared inputs before paired runs. Include the revision, Nix version,
UTC date and starting load. Resolve packaged fixtures independently of the
working directory.

## Allocation

The Bloomery executable selects mimalloc as its Rust global allocator.
Libraries leave allocator selection to the embedding executable.

## Command vocabulary

CLI operation matches select names from a shared command vocabulary.
Documentation checks use those paths without constructing argument payloads.
The vocabulary covers every parser command and subcommand, including help.
