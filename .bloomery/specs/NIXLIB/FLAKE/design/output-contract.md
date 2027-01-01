# Per-system outputs

The `mkFlake` constructor returns this workspace output set for each configured
system.

## Packages

`packages` contains one derivation per discovered binary named `<bin>`,
`<crate>:lib` for libraries when library packages are enabled, and `default`
pointing at the preferred binary. For a binary enabled in `[optimize]`, `<bin>`
is the optimized derivation. Dev-profile binaries are never packages.
`default` prefers a binary named `default` and otherwise uses the first
discovered binary. These are the production derivations the
[CLI build command](../../../CLI/BUILD/design/execution.md#catalog-evaluation)
materializes. Package checks, when enabled, continue to use the release build,
so no check realizes a training run.

## Apps

`apps` contains runnable release binaries named `<bin>`, dev-profile binaries
named `<bin>:dev` when dev packages are enabled, documentation servers named
`<crate>:doc`, and `default` for the preferred binary. For a binary enabled in
`[optimize]`, the `<bin>` app is the optimized derivation; dev apps remain
dev-profile builds. Each app is an attribute set with `type = "app"` and a
`program` path.

## Checks

For every evaluated system, `checks` includes
`"core:treefmt-check"` independently of Rust check and package-check settings.
It validates workspace files selected by the resolved formatter include globs
and includes the treefmt project config. When Git metadata is available, only
tracked files enter its source set; otherwise the Nix workspace root supplies
the source. It does not modify the workspace.

When checks are enabled, `checks` contains `<crate>:check`, `<crate>:test`,
`<crate>:clippy`, `<crate>:doc`, and `<crate>:doctest` for workspace crates.
A library gets `<crate>:doctest` as soon as rustdoc can list an example.
Keep ignored tests visible. Omit unambiguous non-Rust fences and ordinary
assignments. Scan Rust files beside and below the library entrypoint,
including local module and include targets. Retain uncertain sources,
computed documentation, escaping paths and dependencies on workspace
procedural macros or exported macros that may supply examples.
Match raw documentation delimiters including every hash. Treat visible
macro arguments as possible documentation, including attribute and derive
inputs. Judge literal included text within the crate as Markdown. Share
file reads across the scans. Report the retention reason or null for each
selected library in `bloomeryCatalog.<system>.doctests`.
Macros from outside the workspace can generate unseen examples.
`checks.alwaysDoctests` keeps all checks and `alwaysDoctest` keeps one.

Every check except package checks compiles workspace crates once with the dev
profile, and `<crate>:check`, clippy, and documentation stage only their
metadata; package checks use full release crates. `<crate>:check` is generated
only when `checks.crates.enable` is enabled; it is off by default. Even then a
crate has no separate `<crate>:check` while clippy compiles the identical unit:
the same source, features, dependencies and flags, with no extra clippy flags,
so a compile error is reported by `<crate>:clippy`, which names the crate.
Clippy sets `cfg(clippy)` and rustc does not, so a crate keeps its
`<crate>:check` when it, or a workspace crate it depends on (a macro there can
expand to code behind `not(clippy)`), mentions that cfg, has a replaced source
or has a source the scan cannot read. Known gap: macros from crates outside the
workspace that expand to such code are not seen; `checks.alwaysCrateCheck` and
the `alwaysCrateCheck` crate override always keep the check.
The scans share each member’s outgoing edges and judge each crate once,
however many crates depend on it. Share identical source selections and
dependency bindings across checks. Include test and auxiliary inputs only
for the checks that need them. In members that declare a `testOnlyFileset`,
exclude exactly those files from production scans for doctests, exported
macros and the clippy cfg. Preserve the full tree for Cargo target discovery.
Package checks
`<bin>:bin` and `<crate>:lib` are included only when
`checks.packages.enable` is enabled; it is also off by default. Enabling
package checks reuses the release crate and binary derivations.
In Rust workspaces `workspace:lock` validates lock consistency, `workspace:dependencies`
validates dependency inheritance, and `workspace:default-features` validates
disabled default features; each manifest check follows its own check table's
`enable` switch. When enabled, dependency policies add per-member
`<crate>:vulnerabilities`, `<crate>:licenses`, and `<crate>:bans` checks for the
member's resolved dependency context. Bloomery never generates a recursive
`bloomery:check` output.

## Derivation and metadata outputs

`playwrightTest` constructs explicit browser-test derivations for registration
through `extraOutputs`, as defined by [the runner](../../PLAYWRIGHT/design/runner.md).

`crates` maps package IDs to release crate derivations and `cratesDev` maps
workspace package IDs to dev-profile derivations. `lock` exposes the parsed
lock model and `config` exposes the evaluated options.

## Check catalog

`healthSources.<system>` projects each workspace crate's manifest path and
production Rust targets for CLI code health. Root packages use `Cargo.toml` as their relative manifest path.

`bloomeryCatalog.<system>` and `bloomeryPlan.<system>` carry evaluated catalog
facts for `bloomery check`. Each is a derivation that is never built: its JSON
record lives in one environment attribute, so `nix derivation show` of the
flake attribute reads it. The companion `bloomeryStrictPlan.<system>` record
excludes attributes listed in `checks.allowIFD`. Record only those attributes
in `bloomeryExemptPlan.<system>`. Expose the same catalog under
`bloomeryStrictCatalog.<system>` for independent strict caching. Compute records from the final
`checks.<system>`, including `extraOutputs` checks, elevated sub-flake checks,
and generated Billet checks, and exist for every evaluated system.

The catalog advertises `evaluationBaseline` and exposes a lazy `evaluation`
attribute with the final checks and the derivation paths of the workspace's
resolved Rust compiler and optional formatter. Evaluating these
paths requires no check values.

The `catalog` attribute of `bloomeryCatalog.<system>` records every check
attribute name except an exact legacy `bloomery:check`, whether that legacy
attribute exists, the evaluated `core:treefmt-check` derivation path, the
`formatter.<system>` derivation path and executable, and the
`healthSources.<system>` projection. The `plan` attribute of
`bloomeryPlan.<system>` records every other check attribute except
`core:treefmt-check` with its derivation path, or an evaluation failure
marker when the attribute does not evaluate to a derivation. Opted-in entries
include the derivation paths from `passthru.bloomeryCutoff.inputs` in `cutoff`.
The selected CLI projection carries the same field. Recorded
derivation paths are plain store references: a record keeps each recorded
`.drv` file without depending on its outputs, so reading a record realizes
nothing.

A plan budget check evaluates `bloomeryPlan.<system>` for fixture workspaces in
a fresh evaluator with a private store and fails when the evaluator's thunk
count exceeds that fixture's budget for the system. Budgets sit about 10%
above the measured count for the pinned nixpkgs and are recorded only for
systems that run the check. Store the per-system limits as Nix attributes in `nix/root-checks.nix`.

## Development shell

When enabled for a Rust workspace, `devShell` includes `rustc`, `clippy`, `cargo`, the selected
linker and user packages. It runs the configured shell hook on entry.
Consumer flakes also include the Bloomery CLI. When a workspace build script
needs Tailwind, the shell provides the Tailwind CLI and `TAILWIND_CLI` as
described in [Topcoat assets](../../GRAPH/design/topcoat-assets.md#tailwind).
When disabled, `devShell` is null and `mkFlake` omits the default shell.

## Formatter

`mkFlake` exposes `formatter.<system>` as a treefmt wrapper built from the
resolved formatter graph. The wrapper includes the default formatter set, with
`toml-sort` enabled, and runs the enabled formatters in the resolved order. The
output is present for every selected system regardless of check enablement.

## Optional Rust workspace

The configured Cargo manifest activates the Rust graph. In its absence packages,
apps and health sources start empty. The formatter, development shell, extra
outputs and sub-flakes remain available. Rust checks and locks are omitted.
Before the first Rust sync the development shell provides Cargo. Named Rust packages and
apps direct callers to `bloomery sync` until the required locks exist.
Without a manifest, rustfmt defaults to disabled. Rust checks still enforce lock freshness.

## Development binaries

`devBinaries` maps binary names to the packages used by the corresponding `:dev` apps. The map is empty when development apps are disabled. Checks can declare these packages as cutoff inputs without parsing app program paths.
