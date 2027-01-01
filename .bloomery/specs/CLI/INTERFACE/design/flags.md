# Flags and option values

## Shared-purpose options

Shared-purpose flags use the same name and behavior across the application
commands:

| Command | Option | Accepted values | Default |
| --- | --- | --- | --- |
| `check` and nested commands | `--json` | flag | human-readable text |
| `skill export` | `--json` | flag | Markdown preview or silent file export |
| `skill export` | `--out` | directory path | stdout |
| `skill export` | `--force` | flag | protect existing documents |
| `init` | `--json` | flag | human-readable text |
| `init` | `--template` | `basic`, `axum`, or `topcoat` | `basic` workspace template |
| `init` | `--force` | flag | refuse a non-empty target |
| `check`, `check list` | `--check` | repeatable exact ID or quoted glob | all available checks |
| `check`, `check list` | `--system` | repeatable system name | host Nix system |
| `check` | `--jobs` | positive integer | logical CPU count, minimum 1 |
| `check` | `--fail-fast` | flag | finish all selected checks |
| `build` | `--package` | repeatable exact name or quoted glob | all host packages |
| `build` | `--system` | repeatable system name | host Nix system |
| `build` | `--check` | flag | realize without running the check suite |
| `build` | `--json` | flag | human-readable text |
| `check` | `--init-durations` | write mode, duration policy and Nix selection required | use fresh builds only |
| `check` | `--init-eval-costs` | write mode, evaluation policy and Nix selection required | reuse unchanged profiles |
| `check timings` | `--tests` or `--binaries` | mutually exclusive views | builds and evaluation |
| `check timings` | `--limit` | positive count | 20 |
| `check flakes` | `--repeat` and `--check` | positive variant count and Rust test selector, together without pagination | list evidence |
| `check flakes` | `--seed` | starting seed with `--repeat`, all seeds in 0 through 9223372036854775807 | runner selects seed |
| `check failures`, `check details`, `check timings`, `check health`, `check health update` | `--run` | retained run ID | latest completed workspace run |
| `check list`, `check failures`, `check flakes`, `check health` | `--offset`, `--limit` | nonnegative offset, positive limit | offset 0, limit 20 |
| `check details` | `--offset`, `--limit` | nonnegative offset, positive limit | failure-focused offset, limit 40 |
| `review` | `--json` | flag | human-readable text |
| `sync` | `--json` | flag | human-readable text |
| `spec` | `--json` | flag | human-readable text |
| `spec list` | `--area` | area identifier | all areas |
| `spec list` | `--feature` | feature identifier | all features |
| `spec list` | `--group` | group name | all groups |
| `spec add` | `--title` | literal title | required |
| `spec add` | `--ears` | TOML inline table | required |
| `spec add` | `--design` | feature-relative path with optional anchor | feature README |
| `spec add` | `--manual` | flag | automated verification |
| `config` | `--json` | flag | human-readable text |
| `config list` | `--prefix` | dotted key prefix | all catalogued keys |
| `config upgrade` | `--dry-run` | flag | write the upgraded file |
| `config upgrade` | `--diff` | flag | do not compare recommendations |
| `sync` | `--update[=LIST]` | optional comma-separated `nix`, `rust` list | no upgrades; reconcile Cargo and Bloomery locks |
| `disk` | `--json` | flag | human-readable text |
| `disk` | `--system` | repeatable system name | host Nix system |
| `disk` | `--scope` | `all`, `runtime`, or `build` | `all` |
| all commands | `--color` | `auto`, `always`, or `never` | `auto` |
| all commands | `--no-write` | flag | workspace writes enabled |
| all commands | `-h`, `--help` | — | — |

`--json` is a shared global option, accepted before or after the subcommand. It
selects machine-readable output for every application command; no
command-specific `--format` or alternate JSON spelling is exposed. Human-readable
output is the default and follows the shared
[presentation grammar](presentation.md).

`--color` is a shared global option that selects styling for human output.
`auto` colors only eligible terminal streams, `always` forces styling of human
output even on a redirected stream, and `never` disables styling. `--json`
always omits ANSI regardless of `--color`. `auto` honors non-empty
`NO_COLOR`, `TERM=dumb`, and JSON mode. An unsupported `--color` value is a usage
error. See the [output contract](output.md) and
[presentation grammar](presentation.md#non-interactive-and-color-control).

`--no-write` is a shared global workspace-write policy, available before or
after application subcommands. It prevents mutations to the workspace (or the
`init` target) and returns a usage error for operations that require such a
mutation. Check execution has an explicit no-write plan: it runs the native
treefmt check as ordinary Nix work and does not replace the health baseline.
Internal run records, logs, and Nix store outputs remain allowed. The name follows the
existing short boolean global flags; `--read-only` would imply that these
internal execution outputs are also disabled. See the
[workspace write policy](no-write.md).

Bloomery does not expose a command-specific repository-root flag. Check and
review use the current working directory, as does sync. Init instead accepts an
optional positional target directory that defaults to the current working
directory, and its `--template` value names a bundled template. Init refuses a
non-empty target unless `--force` is supplied.

Skill export uses the explicit output directory or stdout. It requires no
workspace. Check, build, disk, review, sync and spec require both a root
`flake.nix` and `.bloomery/config.toml`. Init, config, parser help and version
output are exempt. The CLI parser also
supplies the `help` subcommand for displaying command help.

Check selectors form a union and must each match. `*` and `?` are the supported
case-sensitive anchored glob operators. Offsets are zero-based; limits remain
subject to an 8 KiB serialized-output ceiling. Invalid numbers are usage errors.
Execution-only flags are not accepted on retrieval commands. See
[selection](../../CHECK/design/execution.md) and
[seeking](../../CHECK/design/details.md).

For sync, bare `--update` updates both Rust dependencies and Nix flake inputs.
The shared command preflight always requires `flake.nix`; an explicit list
updates only those ecosystems. Both `--update=nix,rust` and `--update nix,rust`
are accepted.
Unknown values, empty elements, an explicit empty list, and repeated flags are
usage errors; duplicate names are deduplicated. Every successful sync still
reconciles Cargo.lock and regenerates bloomery.lock. See the
[sync selection contract](../../SYNC/design/sync.md#invocation-and-update-selection).

For config, `--prefix` is accepted only by `config list` and restricts the
listing to keys whose dotted path starts with the supplied value; an unknown
prefix yields an empty listing. `--dry-run` is accepted only by `config
upgrade` and reports the keys that would be added without writing, while
`--diff` reports the recommended-versus-current comparison without writing.
`--dry-run` and `--diff` are mutually exclusive and both are usage errors on
other config subcommands. See the
[config editing contract](../../CONFIG/design/editing.md) and
[upgrade contract](../../CONFIG/design/upgrade.md).

For spec, `--area`, `--feature`, and `--group` are accepted only by `spec list`
and restrict the listing to records matching every supplied filter; an unmatched
filter yields an empty listing. `spec add` requires `--title` and `--ears` and
accepts at most one `--design` value and the `--manual` flag. `spec set` takes a
positional field and value rather than flags, and `spec remove` takes an ID.
Use `spec trace` with IDs or `--report` for a complete report. Only report
mode accepts an explicit `--rust-cfg` JSON analysis context. Filter flags are usage
errors on every spec subcommand except `spec list`. See the
[spec editing contract](../../SPEC/design/editing.md) and
[traceability contract](../../SPEC/design/trace.md).

For build, `--package` is repeatable and selects exact package names or
case-sensitive anchored globs; selections form a deduplicated union and every
selector must match. `--system` selects the systems whose packages are
realized, is repeatable, and defaults to the host Nix system. An explicit
missing system is an error. `--check` gates package realization on the default
check suite having passed; without it build realizes packages directly. See the
[build selection contract](../../BUILD/design/command.md#selection) and
[check gate](../../BUILD/design/command.md#check-gate).

For disk, `--system` is accepted only for a full-tree measurement and selects
the systems whose Bloomery outputs are measured; it is repeatable and defaults
to the host Nix system. Supplying `--system` with a `DERIVATION` argument is a
usage error because `--system` only scopes full-tree measurements. `--scope`
selects the `runtime` packages, the `build` checks, or `all`; it defaults to
`all`, and a non-default scope with a `DERIVATION` is a usage error. See the
[disk usage contract](../../DISK/design/usage.md#system-scope).

## Explicit systems

Explicit system selection preserves first-occurrence order. System name
validation and deduplication are independent of Nix execution and host
configuration. Host discovery belongs to the Nix adapter.
