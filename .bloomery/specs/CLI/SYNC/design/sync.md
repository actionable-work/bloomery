# Workspace synchronization

## Intent

`bloomery sync` maintains `Cargo.lock`, `bloomery.lock`, and optional
`flake.lock` updates across the root and its configured sub-flakes. The Rust CLI
orchestrates tools and owns Bloomery lock generation without evaluating or
building Nix outputs.

The global `--no-write` option is a usage error for sync. Reject it before
running Cargo or Nix, even when the current lockfiles would remain unchanged.

## Invocation and update selection

Run from the workspace root (the current working directory). There is no root
argument or upward workspace search. The root requires
`flake.nix` and `.bloomery/config.toml`. Lockfiles and the spec tree may be absent.

```text
bloomery sync
bloomery sync --update
bloomery sync --update=rust
bloomery sync --update=nix
bloomery sync --update=nix,rust
bloomery sync --update nix,rust
```

`--update` accepts an optional, nonempty comma-separated list of `nix` and
`rust`. Both the equals and separate-argument forms are supported. Unknown
values, empty elements, and an explicitly empty list are usage errors before
mutation. Selection is order-independent; duplicate names are deduplicated.
Repeated `--update` flags are rejected to avoid ambiguous merging.

| Invocation | Rust dependency policy | Nix input policy |
| --- | --- | --- |
| no flag | Reconcile manifests, preserve locked versions where possible | Leave `flake.lock` untouched |
| bare `--update` | Update all dependencies within Cargo manifest constraints | Update all Nix inputs |
| `--update=rust` | Update all dependencies within Cargo manifest constraints | Leave `flake.lock` untouched |
| `--update=nix` | Reconcile manifests, preserve locked versions where possible | Update all Nix inputs |
| `--update=nix,rust` | Update all dependencies within Cargo manifest constraints | Update all Nix inputs |

Bare `--update` selects both Rust and Nix upgrades for every applicable flake.
Each Cargo workspace reconciles `Cargo.lock` and regenerates `bloomery.lock`,
including when only Nix upgrades are selected. `bloomery.lock` is derived from
the Cargo resolution.

## Sub-flake traversal

Follow each `[flakes.<name>].path` in the declaring flake's configuration,
regardless of output elevation settings. Traverse from the root in depth-first
order, sorting siblings by entry name. Require a relative path without `..`
components, resolving to a strict descendant with `flake.nix`. Process each
canonical directory once even when several entries refer to it.

A flake with a `Cargo.toml` at its flake root owns a Cargo workspace and receives
the Cargo and Bloomery lock stages. A Nix-only child participates in Nix input
updates. A missing child `.bloomery/config.toml` ends descent at that child.
Validate every present child configuration and all configured paths before
running mutating tools. Config recommendations apply to the invocation root.

## Execution pipeline

1. Parse CLI arguments and determine the root.
2. Preflight the root, the configured sub-flake tree, and required executables.
   Cargo is required only if a visited flake has Cargo.toml. Nix is required for Nix updates.
   Reject non-root `build.cargoToml` paths before mutation. If Cargo is missing,
   suggest staging Cargo.toml and re-entering the development shell.
3. Emit recommendations for a Rust root. If no flake has Cargo.toml, report
   skipped Rust updates once and ignore release timing overrides.
4. In each flake directory, perform selected Nix upgrades first via
   `nix flake update`. For GitHub inputs, append the first nonempty
   `GITHUB_TOKEN` or `GH_TOKEN` as `extra-access-tokens = github.com=<token>` to
   the update child's `NIX_CONFIG`. Preserve configured tokens and their
   precedence. Warn and skip non-UTF-8 variables. Identify invalid tokens
   by variable name alone. Keep credentials off disk and command lines.
   Redact tokens from both streams before reporting or recording diagnostics.
   Nix can create a missing `flake.lock`; input-free flakes
   may have no lock to report. Plain sync leaves Nix locks untouched.
5. For a Rust upgrade, run `cargo update --manifest-path <flake>/Cargo.toml`.
   Otherwise resolve via `cargo metadata --manifest-path <flake>/Cargo.toml
   --format-version 1`, without `--locked`, allowing Cargo to repair or create
   `Cargo.lock`. This reconciles manifest changes without deliberately upgrading
   already compatible locked dependencies. Do not delete the lock or run
   `cargo generate-lockfile` as the normal refresh strategy.
6. Obtain final metadata via `cargo metadata --locked --manifest-path
   <flake>/Cargo.toml --format-version 1`. This must not further mutate the Cargo
   resolution. Generate the Bloomery lock from this snapshot and the final
   `Cargo.lock` hash.
7. Publish the generated lock safely. Report completion after the last flake.

Cargo remains the feature-resolution authority. Sync derives the dependency-edge
unit graph from the final locked resolution and adds no target or feature
selection flags of its own. Normal reconciliation may change versions when
manifest changes require it and may access the network. It is not an offline
mode and does not promise that Cargo.lock will be unchanged. Neither sync nor
update modifies dependency constraints in Cargo.toml.

Sync dispatch must happen before specification loading in the CLI. Missing or
invalid specs and uncovered requirements cannot prevent lock repair. This is
separate from rejecting an invalid configuration file.

## Bloomery lock format and publication

Sync records each Git package’s `git-subdir` from Cargo’s manifest path relative
to Cargo’s git/checkouts repository and revision directory. Diagnose unsupported
submodules and vendored Git sources explicitly. The root is `.`. Nested paths use `/` separators.

Emit the version-7 TOML contract consumed by the Nix builders. The file stores
each resolution once; the Nix reader expands it to full records.
Versions 5 and 6 require explicit edition, proc-macro, context package lists
and table edges. Reject version 7 shorthands and name unknown edge fields.

- Generated-file header and `version = 7`.
- `manifest-hashes` maps local package names including excluded and external path dependencies to SHA-256 digests of compact,
  key-sorted JSON. Include package identity, edition, license fields, links,
  build script, target discovery flags, library and binary declarations,
  features, normal, build, dev and target-specific dependencies, and the
  workspace declarations inherited by that member. Ignore TOML trivia,
  profiles, and unrelated workspace declarations.
- `cargo-lock-hash`: SHA-256 of final `Cargo.lock`, normalizing CRLF to LF,
  matching the Nix lock validator.
- Each crates.io package records its RFC 3339 `published` time and boolean `yanked` status.
- A `packages` table keyed by `name-version`, covering resolved packages with
  their workspace-wide active `features`, activated `dependency-edges`,
  `proc-macro`, edition metadata, optional `lib-name`, and optional `license`
  and `license-file` metadata from the final `cargo metadata` package records.
- External libraries carry a package-relative `lib-path`, optional additional
  `crate-types`, optional `build-script` path and optional `links`. Only a
  resolved custom-build target enables a script for these records.
- A `contexts` table keyed by workspace member. Derive each closure from the member and selected edges. List packages only for non-derivable sets.
- A package resolved differently in some context than in the global record
  stores each such distinct resolution (`features` and `dependency-edges`) once
  in a `variants` array of tables. Variants sort canonically. A context's
  `variants` table maps each such package to its variant index. Listed packages
  without an entry use the global record.

Records omit an empty `features` or `dependency-edges` list. No record stores a
`dependencies` list; readers derive it as the sorted, deduplicated package
projection of the edges.

Read-only lock consumers share one immutable record for each global resolution
and each selected variant across member contexts. Each context retains its own
membership. Validate every context and preserve the same canonical encoding
as the mutable model.

### Library names and dependency edges

`lib-name` is the library target's `targets[].name` from the final locked Cargo
metadata, including proc-macro targets. It is absent only for packages without
a library target. A binary, example, test, or build-script target is not a
library. Package keys remain `name-version`; library names never replace them.

Each `dependency-edges` entry is an inline table recording `package` (the
resolved package key), `extern-name` (Cargo's resolved dependency name), `kind`
(`normal`, `build`, or `dev`), and optional `target` (Cargo's target condition).
`extern-name` is omitted when it equals the dependency's `lib-name`, and `kind`
is omitted when it is `normal`. Derive these from
`resolve.nodes[].deps` and its `dep_kinds`, joined by exact Cargo package
identity. Retain distinct aliases of the same package and aliases selecting
different package versions. Do not reconstruct these identities from a package
name or a textual manifest search. Feature activation still uses the Cargo
dependency declaration key, which can differ from both `lib-name` and
`extern-name`.

Every global and context record contains the edges active in that resolution.
Keep dependency kind and target conditions until build-unit selection. An edge
alias belongs to its consumer and never changes the dependency's artifact name.
The graph and builder contract is defined in
[Library names and dependency aliases](../../../NIXLIB/GRAPH/design/library-names.md).

Canonical edge order is `(package, extern-name, kind, target)`, with an absent
target sorting before a present target. Deduplicate only identical edge records.
Validate library names, edge identifiers, referenced packages, and dependency
projections before publication. Reject conflicting aliases within one active
compilation unit; mutually exclusive target or host/build edges may reuse a
name. A package without a library cannot satisfy a Rust library dependency.

### Canonical publication

Global and context records capture only dependencies activated by their Cargo
resolution, excluding inactive optional and weak edges. Retain target predicates
on activated edges so build-unit selection can exclude inapplicable branches.
Contexts do not depend on `build.unify`; toggling that setting leaves
the lock valid and byte-identical on regeneration. Derive graph edges and package
license metadata from the same final locked Cargo metadata snapshot, retaining
the edition fallback (`2015`). License metadata adds no Cargo invocation.
Library and edge metadata use that snapshot without additional Cargo invocations.

Canonical output sorts package keys, context keys, context package lists,
variants, feature names, and edges, and correctly escapes TOML strings.
Identical resolution inputs produce identical Bloomery lock bytes. If multiple
distinct Cargo package identities collide on a `name-version` key, fail with an
actionable unsupported-resolution error instead of silently overwriting a
record. A future lock format change to represent that case is out of scope.

Serialize and validate the entire candidate before writing. Write to a temporary
file beside `bloomery.lock`, then atomically rename into place; clean up temporary
files on failure. Leave an existing identical lock unchanged. Failures before
publication preserve the previous Bloomery lock (or leave it absent if none
existed).

## Recommendations

Use a built-in, versioned-with-the-binary catalog. Each entry contains an exact
TOML key path, a short benefit description, and actionable configuration
guidance. Entries must refer to keys supported by that Bloomery release;
recommendations do not imply a new config schema or remotely fetched policy.
This advisory subset is derived from the CLI-owned recommended-default catalog
defined by
[PARSER/CONFIGURATION](../../../PARSER/CONFIGURATION/design/config-file.md#recommended-default-catalog);
the corresponding default value is materialized by `bloomery config upgrade`.

The initial catalog targets existing check/evidence scanner switches:

| Key | Benefit / guidance |
| --- | --- |
| `scanners.rust.enabled` | Rust evidence scanning; enabled by default over `packages/rust/**/*.rs` |
| `scanners.playwright.enabled` | Playwright evidence scanning; enabled by default over `packages/playwright/**/*.spec.ts` and `packages/playwright/**/*.test.ts` |
| `scanners.nix.enabled` | Nix check evidence scanning; enabled by default over the default Nix paths |

These are the existing scanner keys associated with check evidence. The Nix
build `[checks]` table is a separate build configuration surface and is not part
of this recommendation catalog. Recommendations suggest evaluating
applicability, not blindly enabling every scanner. No repository-language
heuristics filter this initial catalog.

Parse the config into a raw TOML value tree as well as the validated typed
configuration. Compare each catalog path to the raw tree **before default
insertion**. An absent leaf is a recommendation even if its parent table exists;
an absent parent means its descendants are absent. An explicit leaf suppresses
that recommendation, including `false`, `true`, or any other schema-valid
value. Values materialized by `bloomery config upgrade` are explicit and
therefore suppress notices; materialized or user-authored config always wins. An
invalid value is a config error, not an absence. TOML dotted keys and
inline tables have the same presence semantics as regular tables.

For example:

```toml
[scanners.rust]
enabled = false

[scanners.playwright]
# enabled intentionally not configured yet
```

This suppresses the Rust notice and reports the Playwright and Nix keys. A
present empty config reports all three. Missing auxiliary keys such as `paths`
are not independent recommendations unless they become catalog entries later.

Sort notices by full key path and emit each at most once per invocation. Describe
an absent entry as “recommended feature not yet configured,” not necessarily a
feature introduced since the user's last run. Repeat on later syncs until the
key is configured, including explicit disablement. Store no seen/version state;
new catalog entries naturally appear for absent keys after a CLI upgrade.

## Missing configuration

The root `.bloomery/config.toml` is required. When it is absent, sync stops before
reconciliation and reports a `ConfigurationError` naming the path and
recommending creation of the file. Sync does not create or edit `.bloomery/` or
the config automatically. A dangling config symlink or another read failure is
also an error, not a missing-file default. Missing specs do not change this
behavior.

Example error:

```text
error: .bloomery/config.toml is required; create it to configure Bloomery before running sync.
```

## Failures and output

Return `0` only after all requested operations and Bloomery lock publication
succeed. Warnings and recommendations alone do not change success. Return `1`
for configuration, prerequisite, tool, generation, or write failures, and `2`
for CLI usage errors. Identify the failing stage, retain useful subprocess
stderr, and do not report completion or run later stages after a failure.

Use stdout for stage progress and completion, stderr for warnings,
recommendations, and failures. Human output follows the shared
[presentation grammar](../../INTERFACE/design/presentation.md): the root heading,
status vocabulary, semantic color roles, and one closing summary. A successful
summary identifies reconciled locks and selected update ecosystems. In a
multi-flake run, child progress and completed stages identify the child by
path relative to the invocation root. Failures identify the affected child,
and the structured result reports reconciled lock paths relative to the root.
`sync --json` carries its structured success or failure payload as the
`result` of the shared [JSON envelope](../../INTERFACE/design/output.md#json-envelope). No
interactive confirmation is introduced. Invoke subprocesses with structured
arguments rather than interpolated shell commands.

There is no cross-lock transaction: Cargo and Nix own their writes. If a later
stage fails, earlier lockfile updates may remain. Report completed stages and
warn that locks may be partially synchronized; advise rerunning `bloomery sync`
after fixing the error. Preserve tool-owned changes except rejected Rust resolutions. Never overwrite the old
Bloomery lock with partial data. Concurrent runs in the same root are unsupported
in this initial design; callers must serialize them.

## Nix migration

Remove `apps.lock` and the old lock-app/script exports throughout Bloomery's
flake and workspace construction API, including `mkFlake`. Do not introduce
`apps.sync`, a `lock` alias, or a `bloomery lock` subcommand. This is a deliberate
breaking removal; unrelated app outputs are unaffected.

Documentation and lock-validator repair messages use `bloomery sync`; consumers
obtain the command from Bloomery's `bloomery` package. Nix lock validation
remains read-only and does not invoke sync automatically during builds or
evaluation.

## Verification plan

Use temporary workspace fixtures and injectable subprocess runners for the
shared flake preflight, update selection, tool failures, and partial-success
reporting. Cover nested configured flakes, duplicate paths, a config-less Cargo
child, and a Nix-only child. Exercise real Cargo fixtures for missing and stale
locks, version preservation, explicit updates, and compatible metadata
generation. Test byte-level lock stability, escaping, collision rejection, CRLF
hash agreement with the Nix consumer, and safe publication under injected write
failures.

Use config fixtures for absent files, empty files, missing parents/leaves,
explicit false/true, dotted keys, inline tables, malformed files, and future
catalog entries. Assert stable notices and no config mutation. Verify sync works
with missing or uncovered specs when a root flake is present, and rejects a
missing root flake before invoking tools or mutating locks. Nix integration tests
assert lock-app exports are absent across consumption styles while normal
workspace apps and lock validation remain available.

## Registry releases

On Rust updates compare original crates.io pins with refreshed yank status. Restrict direct replacements and bypasses to the original major line (minor for 0.x, patch for 0.0.x). Only a dependent update can change lines. For each yanked lock prefer the newest non-yanked release through the cutoff, including downgrades. If none fits, try later publications in chronological order and report each cooldown bypass with crate, old and new versions and publication date. Cargo validates all incoming constraints. Retry blocked pins after semver-compatible dependent updates under the same policy. Fail unresolved repairs with a dependency chain, pinned version and reviewed exception guidance. When cooldown blocks a transitive dependency, fail with the original yank, attempted fix and dependency chain. A Cargo diagnostic of `version <semver> is yanked` triggers precise repair followed by another broad update and policy pass. Plain sync only refreshes the snapshot.

Zero cooldown disables age filtering. Rust updates require registry records for original and resolved crates.io pins to detect yanks. Every sync requires final pin records for the lock snapshot. For plain sync reuse unchanged published pins with local sparse yank flags. Fetch release histories for new or changed pins and missing metadata. Preserve the locked publication time over sparse pubtime. Sparse yank flags win on hits and misses. Use API flags only for versions absent from the index. Offline use cached releases regardless of age or sparse records with publication times. Fail closed on incomplete required data.

Keep up to 2048 per-crate versions responses under the user cache directory. Refresh after one hour to bound stale registry data well inside the default seven-day cooldown while sharing results across nearby syncs. Refresh earlier for missing requested or sparse versions.

Serialize API attempts under a shared cache lock and space them at least one second apart. Identify Bloomery by version and public homepage. Retry HTTP 429 and 5xx with exponential backoff and jitter respecting Retry-After across processes. Bound each lookup including contention and retries to 60 seconds and report the crate and wait on failure. Cap shared reservations at one hour even after clock rollback and report the original Retry-After. Replace corrupt reservations with a one-second wait. Prune abandoned temporary files and refetch corrupt histories.

When HTTP 429 or 5xx exhausts the deadline, warn and use sparse publication times for the required pins. Require every publication time for full history queries. Never cache a partial history as complete.

Rust updates use Cargo resolution and precise pins until stable. Use the sparse index and cache versions API results per name. Leave Git, path and Nix inputs outside the age policy. Restore Cargo.lock when release selection fails.
Subtract the configured release age (seven days by default) from UTC midnight.
Accept an explicit RFC3339 cutoff instant.
Select the newest compatible release published on or before the cutoff.
Exclude yanked candidates.
Consider prereleases only on already locked prerelease lines.
Resolve distinct major lines of a crate independently.
Preserve and report already locked recent non-yanked versions.
Bypass age filtering for exempt names or a zero duration.
Fail closed when required registry data is unavailable.
Record publication time and yank status for each crates.io lock entry.
Include current, newest and eligible releases with timestamps in human and JSON results.
Reuse release data across resolutions for each crate.
Accept a one-run release age override for Rust updates.

Version 7 uses strings for ordinary edges with default bindings. Share identical
variant maps via direct selections references. Default to edition 2021 and
ordinary crates. Published packages default to unyanked with library names
derived from the package name and paths of src/lib.rs. Empty names or paths
suppress these defaults. Preserve explicit overrides.
