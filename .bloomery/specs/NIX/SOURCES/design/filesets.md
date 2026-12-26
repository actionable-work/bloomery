# Fileset selection

## Default member sources

Resolve pinned Git packages only at the locked checkout-relative `git-subdir`.
Validate the manifest name. Select the entire pinned subtree including links,
excluding nested members, `target` and `.git`. Honor explicit source overrides. Reject unsafe or absent paths and missing or mismatched manifests
with package, URL, revision and `bloomery sync` guidance. Library builds verify
the unpacked package name and require the real library entrypoint.

Each member has a fileset rooted at its crate directory and materialized with
`lib.fileset.toSource`. Selection is based on the member's build inputs rather
than subtraction of a few generated directories from the entire crate tree.

The common compilation fileset includes:

- The member `Cargo.toml` and Rust sources, including root-level, symlinked,
  and manifest-declared entrypoints.
- Complete source directories containing those entrypoints, preserving relative
  layout and non-Rust files used by `include_str!`, `include_bytes!`, and macros.
- Sibling module directories resolved from root-level entrypoints (`mod
  helpers;` selects `helpers.rs` or the complete `helpers/` tree), without
  selecting the package root.
- Crate-local `assets`, `static`, `public`, and configured `assetDirs` consumed
  by the builders.

Library-only selections omit conventional binary paths and distinct explicit
binary entrypoints outside the library module tree. Normal builds install a
deterministic projection of the member manifest. Tests and whole-target
analysis retain its original bytes. Script compilation selects the script and
its sibling Rust modules plus crate-relative `buildScript.extraSources` inputs. Execution sees the complete selected crate tree.

Custom asset directories are combined from default, colocated, and explicit
overrides, keeping the first occurrence of each directory.

A supported entrypoint outside `src/` that is a symlink is selected like any other entrypoint.
Because filesets preserve symlinks but cannot select their targets, and
unresolved targets would leave the build source dangling, the build source also
materializes each link's dereferenced content at the link's in-crate target
path. Rust resolves nested modules relative to the link location, so the
resulting tree keeps the effective module layout and never selects the
enclosing package root.

Test derivations additionally include their integration-test sources and fixture
inputs. Test-only trees and auxiliary inputs do not enter production compilation
or packaging unless explicitly declared as common inputs. Clippy, rustdoc, and
doctests receive the inputs consumed by their respective builder phases.

A string `package.readme` selects that crate-relative file, including for
`#![doc = include_str!("../README.md")]`. Selection never scans Rust or
infers a README from its filename. Use a custom fileset for other inputs.
Default source trees reject symlinks under `src/` because Nix
preserves absolute links and cannot inspect their destinations at evaluation.

Undeclared crate-root README files, standalone documentation, Bloomery
specifications and run data, VCS metadata, editor state, build outputs, result
links, and development-environment state are excluded from default Rust inputs.
A root package follows the same policy as a nested member; the workspace root
is not implicitly a source tree for every package. Other member trees are not
recursively included merely because they reside beneath a root package.

Keep all files inside a selected source, fixture, or asset directory regardless
of extension. Extension-only Rust filtering is insufficient, and blanket
Markdown exclusion is incorrect.

## Explicit selection

Source precedence is explicit `src`, then explicit `fileset`, then the default
member fileset. A custom fileset replaces the default selection; callers include
all necessary inputs and preserve the required crate-relative layout. Explicit
selection can include otherwise excluded files, including Markdown and data
outside conventional source directories. Filesets are materialized relative to
a containing root that preserves the builder's crate-relative paths.

An explicit source derivation is authoritative and is not re-filtered. An
explicit local path selects that subtree, not its enclosing flake snapshot;
its inclusion policy is caller-owned. Accepted local inputs are path values or
context-bearing absolute strings; both are materialized as isolated trees with
a stable name. General-purpose dependency, flag, and environment overrides
remain common inputs. Test-only repository support uses phase-specific inputs
rather than common overrides.

Library and binary entrypoint availability follows the effective selected
source, including custom fileset membership, so an explicit override may add or
remove a member's library entrypoint. An opaque source derivation falls back to
the raw member manifest.

Each member override exposes a `test` namespace with `nativeBuildInputs`,
`buildInputs`, `env`, and an additive fixture `fileset`. Default, colocated,
and user test settings merge independently of the common settings and overlay
only the test builder. The additive fileset unions with the common compilation
selection; an explicit full `src` or `fileset` remains caller-owned.

## Test-only files in source directories

A local member can declare a crate-relative Nix `testOnlyFileset` when
files under a production source directory belong exclusively to tests.
Subtract these files from the default production tree before projecting
the library, binaries and build script inputs. Keep the usual manifest
projection, source layout, assets and nested-member exclusions. Include
the declared files in the test and all-target trees alongside integration
tests and `test.fileset` fixtures. Leave discovery on the original tree.

The member author owns this declaration. Keep every file unless explicitly
selected, regardless of its name or Rust attributes. Reject a declaration
combined with `src`, `fileset` or a pinned tree. Reject overlap with
`Cargo.toml`, any production Cargo target entrypoint or declared
`buildScript.extraSources`. Name the conflicting input in the error.

## Assets and auxiliary trees

Workspace `assets`, `static`, and `public` are independently materialized source
trees. Explicit local asset paths likewise select only their own contents.
Only derivations that consume or install an asset depend on that asset tree.

Repository test-support trees select exactly the files inspected by the tests:
layout support selects the workspace manifest and binary entrypoints;
Nix API migration support selects the API files those tests inspect. Their
builders use filtered roots before interpolating any path into shell commands,
environment variables, or symlink targets. A selected subpath of an unfiltered
flake root is not an isolated input. Identity coverage imports these actual
overrides against paired enclosing snapshots so unrelated prose preserves
support and consumer identities while edits to selected support files change
consuming tests only.

The source-isolation suites take the production Nix library, the tool
sources, the base fixture and the Python driver. Use the dedicated tool
manifest and locks from `benchmarks/quick/tools` so the evaluator can check
every member manifest without pulling in unrelated Rust members.
Pass the overrides guide separately to the suite that evaluates its example.
Supply the CLI only to suites that sync the fixture or export skills.

The bundled template catalog at `templates/` is an auxiliary input of the crate
that ships `bloomery init`. It lives outside that crate's directory, so an
explicit fileset selects it and materializes it at a stable path. Template edits
change only derivations that bundle the catalog. Templates are scaffolding
inputs, not workspace member sources, and remain outside scanner targets.

## Training inputs

An optimized binary's training inputs are selected independently of the
compilation fileset. The training script named in `[optimize.<bin>].script` is
materialized as an isolated tree, and a crate override's additive
`optimize.fileset` is unioned with the training inputs without replacing the
compilation selection. Training tool packages come from the crate's
`optimize.nativeBuildInputs` and `optimize.buildInputs`. Training inputs are
confined to the optimized derivations and never enter the release or dev
compilation used by dev apps and checks.
