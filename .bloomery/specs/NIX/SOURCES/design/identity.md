# Derivation identity and rebuild boundaries

## Content identity

A filtered tree's store identity depends on its selected contents, relative
layout, and a stable source name, not the absolute checkout location or enclosing
flake snapshot hash. Identical selected trees from different flake snapshots
produce identical source store paths.

Every build-time path reference uses an isolated tree or an explicit external
input. Raw workspace paths do not leak into derivation attributes, generated
shell scripts, environment variables, or symlink targets. Removing string
context is not a substitute for materializing required inputs in the store.
Evaluation may read manifests and locks from the flake snapshot; generated
Rust derivations receive the resulting relevant metadata, not the snapshot path
as an incidental build input.

Derivation identity includes selected sources, toolchain, native inputs,
compiler flags, profiles, resolved features, and active dependency derivations.
Unchanged values produce unchanged derivation paths. Registry and pinned Git
crate derivations do not depend on unrelated local workspace content.

## Nested members

Index workspace members by ancestor directory once for production, test
and whole-target sources. Each member excludes all strict descendants in
member name order. Keep the original paths and their Nix context. A sibling
with a shared name prefix and another name for the same directory are
outside that set. Work follows the number of path components and matches,
without comparing every pair of workspace members.

## Invalidation boundaries

| Changed input | Required invalidation boundary |
| --- | --- |
| Unselected README, standalone prose, or `.bloomery/specs` content | No generated Rust package or Rust check changes identity. |
| Selected Rust source or embedded Markdown | Owning member's consuming derivations and active transitive dependents; unrelated members remain stable. |
| Test-only fixture or test-support file | Consuming tests; production packages remain stable. |
| Training script, training fixtures, or training tools | Optimized package and app derivations; the release build and its checks remain stable. |
| Bundled asset | Derivations consuming or installing that asset and their dependents; unrelated crate compilation remains stable. |
| Manifest, lock metadata, profile, feature, or toolchain | Derivations whose effective build inputs change. |

Default normal builds serialize member manifests without development dependencies
(including target-specific ones), tests, benches or examples. Package metadata,
normal dependencies and features remain inputs. Tests and whole-target analysis
retain the original manifest. Resolved dependencies used by doctests remain inputs.

Library compilation, documentation and doctests omit binary-only entrypoints.
Shared module paths remain selected. Build script compilation consumes the
script, local modules, normal manifest and host dependencies. Execution consumes
the executable and complete selected crate tree, including binaries. Script
results can therefore propagate a binary edit to library consumers.

A fileset is conservative within a selected directory. This contract does not
require Rust reachability analysis or output-content equivalence analysis.
Dependency invalidation follows the active resolved graph, separately for dev
and release profiles.

## Automated verification

Use paired workspace snapshots with identical relevant contents and different
unselected contents. Compare selected source store paths and generated
`.drvPath` values under the same system, toolchain, and configuration. Cover
root packages, nested members, symlinked entrypoints, custom filesets, explicit
local paths, auxiliary inputs, workspace assets, and the repository
cli-app/sync support overrides across the `mkFlake` workspace integration.

Negative controls change README and specification content without changing any
Rust derivation identity. Positive controls change Rust source, embedded
Markdown, test fixtures, support inputs, and assets; assert both the expected
changed identities and unaffected identities. Repository support controls pair
enclosing snapshots so unrelated prose preserves support and Rust consumer
identities, while selected support-file edits change consuming test identities
and leave release and dev production packages unchanged. A forked dependency
graph makes transitive invalidation and sibling stability observable.

Realize representative fixtures to verify embedded content, test fixtures,
symlink targets, and installed assets survive filtering. With baseline outputs
already realized, building an unchanged derivation reuses Nix's store result;
wall-clock timing and build-log counts are not the primary regression oracle.

Exercise the following boundaries through paired derivation graphs.

- Isolate local Playwright source strings from enclosing snapshots.
- Confine example and benchmark edits to whole-target dependency analysis.
- Isolate members beneath a root package tests directory.
- Confine unrelated configuration edits to formatting checks.
- Confine license policy changes to license checks when formatting excludes TOML.
- Confine unrelated Nix file edits to treefmt.
- Invalidate only development checks for development profile edits.
- Invalidate only release outputs for release profile edits.
- Preserve derivations across synchronized lock whitespace and comment edits.
- Confine manifest whitespace edits to consumers of the original manifest.
- Limit registry lock updates to consumers.
- Preserve existing derivations when adding an unused member.
- Invalidate build script execution on selected script or source edits.

## Git fetch scope

Fetch the locked commit through its Cargo branch or tag. Use the default
branch for unqualified sources. Allow all refs for opaque revision selectors
whose containing branch is unknown. Reject missing commit fragments before
fetching and direct the user to `bloomery sync`.
