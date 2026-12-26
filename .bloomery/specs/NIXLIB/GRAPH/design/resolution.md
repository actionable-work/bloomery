# Lock data and graph resolution

## Workspace discovery

Workspace members come from explicit `build.members` or from the workspace
`Cargo.toml`. Include the root package and expand `[workspace] members`
globs minus `[workspace] exclude` entries. Also include local packages
resolved in Cargo.lock from `[workspace.dependencies]` paths under their
package names, even outside the workspace or under excluded directories. A candidate without a manifest containing a
package name is not discovered.

## Cargo.lock model

`Cargo.lock` is parsed with `builtins.fromTOML`. Each package becomes a node
identified by `<name>-<version>` carrying its source kind, checksum, and
resolved dependency IDs. Missing or ambiguous dependency references are
evaluation errors that name the offending dependency.

## bloomery.lock

A `bloomery.lock` supplies the resolved global package graph and one
resolution context per workspace member. The builder reads versions 5, 6 and 7 of the
[sync format](../../../CLI/SYNC/design/sync.md#bloomery-lock-format-and-publication).
Version 6 adds crates.io publication times and yank status. Only `workspace:yanked`
requires this release data. Direct users to run `bloomery sync` when it is missing.
Reject unsupported versions before checking manifest hashes with `bloomery sync` guidance.
Before consuming locked metadata, compare each raw member manifest with
its recorded digest. A missing or different digest fails `workspace:lock` and
blocks builds with the member name and instructions to run `bloomery sync`.
Allow dev shell evaluation unless `checks.throwOnOutOfDate` requests strict evaluation.
Reading a version-5, version-6 or version-7
lock expands it to full records: a context package without a variant selection
uses the global record, a selected variant replaces it, an edge without
`extern-name` binds the dependency's `lib-name`, an edge without `kind` is
`normal`, and `dependencies` is the sorted package projection of the edges.
Contexts share expanded records, so a resolution repeated across contexts is
one value. Validate the global dependency edges and their sorted package
projection once. A context with the same edges and projection reuses that
validation. Check membership of each dependency in every context, including
when the global record is shared. Validate differing edges or projections
in full against the owning context.

A selection naming a missing variant or an unlisted package fails
evaluation with `bloomery sync` guidance. The global `packages` view records, for
every package, its active features and activated dependencies as resolved with
workspace-wide unification. Each context records the same information for one
member's fully-unified dependency closure. The lock also records proc-macro,
edition, optional Cargo license expression, and optional license-file path per
package, plus a SHA-256 digest of `Cargo.lock`. Package library target names and
resolved named dependency edges follow the
[library naming contract](library-names.md). License metadata is shared by
all contexts. Contexts are
independent of `build.unify`, so changing that setting neither invalidates the
lock nor changes its bytes. `workspace:lock` reports a digest mismatch, and
`checks.lockFreshness.enable` turns it into an evaluation error.

## Feature unification modes

Feature sets must be unified within every final artifact: Rust treats two builds
of the same crate with different features as distinct crates, so mixing their
items inside one artifact breaks type and trait identity. `build.unify`
therefore selects how much is unified, never whether a single artifact is
unified.

With `build.unify = true` (the default), the build uses the global `packages`
view: one cargo-like node per package, unified across the whole workspace.

With `build.unify = false`, each workspace member resolves against its own
context. Every binary, library, test, and documentation artifact of that member
is built from that member's context, so an artifact never mixes crate instances
from two contexts. Members share a package derivation when all resolved build
inputs agree.

## Index fallback

Without `bloomery.lock`, a configured `features.cratesIoIndex` drives the pure
Nix solver: local manifests describe workspace crates and index entries describe
registry crates. The solver resolves the global view and one unified context per
workspace member to a fixed point, honoring optional dependency activation and
`dep:`/`dep?/feat` syntax, and yields the same features and activated edges as
the lock path. The index lacks target paths and editions, so external crate
derivations require a synced lock. `build.unify` selects lowering only. Without either input,
evaluation fails with guidance to run `bloomery sync`.

## Crate nodes and edges

Every package in `Cargo.lock` becomes a release crate node; `cratesDev`
re-evaluates workspace members with dev flags when dev packages or checks are
enabled while sharing non-workspace nodes. The global graph exposes one node per package
keyed by `<name>-<version>`. Each resolution context exposes one node per package
in that context, keyed by the context and the package ID, so the same package may
have distinct derivations in different contexts.

A node's derivation inputs are the crate nodes of its activated dependencies.
Edges always follow the resolved graph for the node's context; a node never
depends on a package that its active features do not activate. Transitive crates
are exposed through a propagated closure so downstream compilation can resolve
indirect crates and proc-macro helpers.

Package IDs select graph nodes; library target names select compiled artifacts;
edge names select the consumer's extern identifiers. These identities remain
separate in every graph variant. Edges retain dependency kind and target
conditions until the consuming build unit selects its dependencies.

## Sources

Workspace nodes use filtered member sources as specified by
[NIX/SOURCES](../../../NIX/SOURCES/README.md). Registry nodes are fetched from
`static.crates.io` with the checksum recorded in `Cargo.lock`. Git nodes are
fetched at the pinned revision from the package source. Any other source is an
evaluation error.

## Override and feature precedence

Effective overrides merge built-in sys-crate defaults, colocated
`overrides.nix` files, and explicit options, with explicit values winning.
Override keys accept package IDs, hyphenated names, and underscored names. A
package's active features come from a per-crate override when present, then the
resolved context or global view, then index-resolved features, and finally the
default feature set.

## Crate identity

Crate identity includes the package ID, active features, selected source
contents, toolchain, native inputs, flags, and profile. Distinct feature sets do
not collide. External crate derivations do not depend on unrelated local
content.

## Evaluation boundary

Graph resolution reads manifests, `Cargo.lock`, and `bloomery.lock` only. It
never runs Cargo, imports from a derivation, or fetches sources during
evaluation; derivation building and source fetching happen only when Nix
realizes the graph.

Version 7 derives context closures from selected edges. String edges select normal dependencies under their library name. Defaults are edition 2021, ordinary libraries, and for published packages a clear yank flag and src/lib.rs for libraries. An empty path suppresses the library path default.

Expand selections references to the named member's variant map. Derive
published library names by replacing package name hyphens with underscores
unless an explicit name overrides the default. Empty names disable it.

Versions 5 and 6 require explicit edition, proc-macro and context package
lists. Reserve string edges, empty library overrides and selections for version 7.
