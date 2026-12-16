# Build configuration

Every build setting that `mkFlake` evaluates comes from
`.bloomery/config.toml`. Settings that require Nix values stay in the
constructor or in `overrides.nix`; the pinned advisory database source is
passed through the `rustsecAdvisoryDb` constructor argument.

## Configuration source

Build settings live in `[build]` and its `[build.toolchain]`,
`[build.profile.release]`, `[build.profile.dev]`, `[build.profile.test]`, and
`[build.flags]` subtables,
plus `[devShell]`, `[checks]`, `[features]`, `[formatters]`, and `[optimize]`.
The `[specs]` and `[scanners.*]`
tables belong to the CLI; the flake interface ignores them. The nested
`[checks.specifications]`, `[checks.codeHealth]`,
and `[checks.clippySuppressions]` tables are
also CLI-owned. The loader accepts and
validates them without generating corresponding Nix checks or applying the
global `checks.enable` switch to them. `[checks.unusedDependencies]` is shared:
its `enable` key belongs to the CLI, while `compiler` and `exceptions` drive the
[unused dependency checks](../../GRAPH/design/unused-dependency-checks.md),
which `checks.enable` gates. Code health uses its
[catalogued shape and constraints](../../../PARSER/CONFIGURATION/design/code-health.md).

The CLI catalogs and type-validates the build keys before evaluation, using the
[schema catalog](../../../PARSER/CONFIGURATION/design/schema-catalog.md). The
flake interface remains authoritative for build-table semantics,
evaluation-time package resolution, and any validation that requires Nix
values.

## Required configuration

`.bloomery/config.toml` is required. All repository commands and `mkFlake` fail
when it is absent; the exemptions are parser help, the `init` command that
bootstraps it, and the `config` command whose mutating operations create it
with a warning. When
the file is missing, `mkFlake` fails evaluation with a `bloomery:`-prefixed
message naming the missing path.

The top-level integer `version` is required. Format `4` is current. Missing,
malformed and unsupported versions fail before build settings are consumed.
For formats 1 through 3, `mkFlake` supplies a minimal default shell with the
CLI for `config upgrade`, `--help` and `--version`. Workspace commands direct
users to `bloomery config upgrade` until migration succeeds.
The `version` field is format metadata and is not a build option.

## Value encoding

TOML values map to the workspace option module as follows:

- Booleans, integers, strings, lists of primitives, and inline tables map to
  the matching option types.
- A package-valued option is a string naming a nixpkgs attribute path, such as
  `"rustc"` or `"llvmPackages.lld"`. It is resolved against the selected
  system's `pkgs`.
- A path-valued option is a repository-root-relative string.

## Build table

`[build]` carries `cargoToml`, `cargoLock`, `bloomeryLock`, `members`,
`profileName`, `libPackages`, `devPackages`, and `unify`. Omitted source path
keys default below the root; an omitted `bloomeryLock` key auto-detects the lock
file. The `libPackages` and `devPackages` booleans are the visibility toggles,
and `unify` selects workspace-wide or per-member unification.

```toml
[build]
cargoToml = "Cargo.toml"
cargoLock = "Cargo.lock"
bloomeryLock = "bloomery.lock"   # omit to auto-detect
members = ["bloomery-cli"]       # omit to build every member
profileName = "release"
libPackages = false
devPackages = true
unify = true
```

## Toolchain

`[build.toolchain]` carries package references plus the linker selector.
Package references use the nixpkgs attribute-path encoding.

```toml
[build.toolchain]
rustc = "rustc"
clippy = "clippy"
cargo = "cargo"
lld = "lld"
mold = "mold"
stdenv = "stdenv"
linker = "lld"                   # "lld", "mold", "system", or omit
```

## Profiles

`[build.profile.release]`, `[build.profile.dev]`, and `[build.profile.test]`
carry the scalar profile settings `optLevel`, `lto`, `codegenUnits`, `panic`,
`strip`, `debuginfo`, `targetCpu`, `overflowChecks`, `linker`, and `linkArgs`.

```toml
[build.profile.release]
optLevel = 3
lto = "fat"
codegenUnits = 1

[build.profile.dev]
optLevel = 0

[build.profile.test]
debuginfo = 2
```

## Flags

`[build.flags]` carries the per-phase flag lists `rustc`, `test`, `clippy`,
`doc`, and `doctest`. Codegen settings belong in the profiles, so a flag list
that sets `opt-level`, `codegen-units`, `debuginfo`, or `overflow-checks` is an
evaluation error.

```toml
[build.flags]
rustc = ["--cfg", "tokio_unstable"]
test = []
clippy = []
doc = ["-Dwarnings"]
doctest = []
```

## Development shell

`[devShell]` carries `enable`, `packages`, and `shellHook`. `packages` uses the
nixpkgs attribute-path encoding.

```toml
[devShell]
enable = true
packages = ["rust-analyzer", "bacon"]
shellHook = "echo ready"
```

## Checks

`[checks]` carries the global `enable` switch and `profile`, the
[check graph mode](../../GRAPH/design/check-profiles.md#check-graph-modes):
`"dev"` (default), `"cargo"`, or `"release"`. Each check has a subtable with an
`enable` switch: `[checks.crates]`, `[checks.packages]`,
`[checks.lockFreshness]`, `[checks.workspaceDependencies]`,
`[checks.noDefaultFeatures]`, `[checks.vulnerabilities]`, `[checks.licenses]`,
and `[checks.bans]`. Every check switch defaults to `false`, so an unconfigured
flake generates no checks. `checks.enable` gates generated Nix checks; the
`lockFreshness` policy applies independently. The vulnerability, license, and
package-ban tables carry allowlists, denylists, exceptions, and license
overrides as described in
[Dependency policy checks](../../GRAPH/design/dependency-policy-checks.md). The
[CLI build command](../../../CLI/BUILD/README.md) remains the production
package path; package checks are available when explicitly enabled.

```toml
[checks]
enable = false
profile = "dev"

[checks.crates]
enable = false

[checks.packages]
enable = false

[checks.lockFreshness]
enable = false

[checks.workspaceDependencies]
enable = false

[checks.noDefaultFeatures]
enable = false

[checks.vulnerabilities]
enable = false
ignoreAdvisories = []

[checks.vulnerabilities.informational]
unmaintained = "warn"
unsound = "warn"
notice = "warn"
unknown = "warn"

[checks.bans]
enable = false
allow = []
deny = []
exceptions = []

[checks.licenses]
enable = false
allow = []
deny = []
exceptions = []

[checks.licenses.overrides]
legacy-crate = "MIT OR Apache-2.0"
```

Informational advisory outcomes are `warn`, `deny`, or `ignore`, and default to
`warn` for `unmaintained`, `unsound`, `notice`, and unknown categories. These
dependency policies produce checks per selected workspace member. When both
`checks.enable` and `checks.vulnerabilities.enable` are true, the
`rustsecAdvisoryDb` constructor input is required.

## Features

`[features]` carries `cratesIoIndex`.

```toml
[features]
cratesIoIndex = "crates-io-index"
```

## Optimization

`[optimize]` is a parameterized build table keyed by discovered binary name.
Each `[optimize.<bin>]` entry carries an `enable` boolean and a
repository-relative `script` required while a training stage is enabled. The
`pgo` and `bolt` sub-tables select the PGO and BOLT stages
independently, and `pgo.scope` chooses whether PGO rebuilds the workspace crates
or the whole dependency closure. The table is
absent by default and builds no optimized binaries; an enabled entry replaces
the binary's exported package and
release app. An optional `[optimize.<bin>.systems.<system>]` table gates the
optimized build to listed systems and is the only place to set `targetCpu`; a
per-system `targetCpu` also tunes the final binary when both stages are
disabled. The
pipeline, training contract, output replacement, and
validation semantics are owned
by [Optimized binary generation](../../OPTIMIZE/design/optimization.md).

```toml
[optimize.my-server]
enable = true
script = "scripts/train-my-server.sh"

[optimize.my-server.pgo]
enable = true
scope = "workspace"

[optimize.my-server.bolt]
enable = true
functions = false
blocks = true

[optimize.my-server.systems.x86_64-linux]
targetCpu = "x86-64-v3"
```

## Formatters

`[formatters]` tunes the formatter set and its ordering graph. Each known
formatter, built in or supplied through the constructor's `extraFormatters`,
has an `enable` toggle and `before`/`after` lists of formatter names. Formatter
bodies carry Nix packages and stay in Nix; `config.toml` only enables and
orders them. An absent table enables the default set, including the `toml-sort`
formatter, with no ordering edges.

```toml
[formatters.toml-sort]
enable = true
before = ["taplo"]
after = []
```

See [Default formatter](formatters.md) for the resolved ordering graph and
its validation.

## Overrides

Overrides stay in Nix. Built-in sys-crate overrides, colocated `overrides.nix`
files, and the `overrides` argument accepted by `mkFlake` merge in the order
described in [Workspace options](workspace-options.md#overrides). They carry
arbitrary Nix values and are not represented in `config.toml`.

## Error handling

An absent configuration file, a syntactically invalid file, an option value of
the wrong type, an unknown key in a build table, an invalid policy outcome or
SPDX expression, a malformed package selector, a formatter ordering cycle, a
formatter self-reference, an ordering edge naming a formatter that is neither
built in nor supplied by the flake, an enabled optimize entry that names an
unknown binary, lacks a script, or targets a platform
that differs from its build platform, and a package
reference that does not resolve in nixpkgs all fail evaluation with a
`bloomery:`-prefixed message.
Bloomery never substitutes defaults for a broken configuration file.
