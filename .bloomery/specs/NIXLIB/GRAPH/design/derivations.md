# Derivation contracts

## Manifest inputs

Nix resolves compiler inputs once per package from Cargo target metadata and
structured workspace manifests. Builders consume those inputs without parsing
manifest text. The edition defaults to 2015. Only the library table selects a
custom library path, otherwise Cargo uses `src/lib.rs`. The same target supplies
the library name, proc-macro flag and crate types. Package `build` selects a
script path, false disables it, and automatic discovery uses `build.rs`.
Package `links` supplies the build script's native library identity.

The lock supplies target metadata for external crates. Missing metadata fails
evaluation with the crate ID and a request to run `bloomery sync`.

The test runner, Topcoat bundler, unused dependency analyzer and dependency
policy tool share one build-platform workspace with checks and dev shells disabled.
Each workspace tool is selected lazily. The standalone artifacts binary can
be selected without evaluating that workspace. Evaluation tests reuse one
tool set for fixtures with the same package set.

## Crate compilation

A crate derivation invokes `rustc` directly. It builds an `rlib` for libraries
and a dynamic library for proc macros, and also emits manifest-declared
`cdylib` and `staticlib` crate types. External crates compile with lints
capped, and compiler metadata and extra filename hashes derive from the package
ID and active features. The builder test suite compiles a proc-macro fixture
crate and asserts its dynamic-library crate type, keeping proc-macro support
covered independently of evidence annotations.

## Dependency wiring and metadata

Direct dependencies are exposed with `--extern <edge-name>=<artifact-path>`
using resolved edge names and each dependency's `nix-support/meta.json`, following
[Library names and dependency aliases](library-names.md). Each
crate records its name, library path, proc-macro flag, link flags and assets.
It publishes sys-crate `DEP_<LINKS>_<KEY>` values in `nix-support/build-script.json` and a
`deps-closure` of the crates downstream compilation stages, as described in
[Crate archives and dependency staging](crate-archives.md).

## Build scripts

A host compiler derivation builds the script from its local modules and build dependencies.
A separate Rust runner executes it against the selected crate source. Builders
share its derivation and immutable OUT_DIR for identical source, features,
profile, toolchain, overrides and dependency inputs. Unused-dependency analysis
also compiles the script for diagnostics. Prebuilt installation skips compilation.

Scripts receive Cargo package identity, CARGO_MANIFEST_LINKS, HOST, TARGET,
NUM_JOBS, RUSTC, resolved features and target rustc cfg values. PROFILE follows
the release or debug graph. OPT_LEVEL and DEBUG follow compiler settings.
Checks, documentation and tests use the debug family. Nix tracks inputs and
schedules jobs, so rerun hints have no effect and no Cargo jobserver is exposed.

Both cargo: and cargo:: emit ordered JSON data for cfg, check-cfg, compiler
environment, native libraries, searches, restricted rustc-flags and scoped linker
arguments. Only matching targets receive linker arguments. Warnings and unknown
directives are visible. Script failure or an error directive stops every consumer
and reports script output including stderr. Explicit metadata and legacy keys
from links crates reach immediate dependent scripts as DEP_<LINKS>_<KEY>.
Script values never become shell source. Native link inputs follow
[Build-script native artifacts](native-artifacts.md).

## Feature compilation

Only resolved features become `--cfg feature="..."` flags and build script
feature variables. Evaluation closes local implications transitively.
`dep:` activates a dependency and `?/` forwards a feature only to an active
dependency. Neither directive becomes a local feature. With non-unified
resolution each member selects its own features and dependency bindings.
Context and package ID identify a graph node. Nix shares library and build-script
derivations across nodes with identical build inputs, including bound dependency
paths. Library names contain the package name and version and may identify a
PGO stage. The resolving member contributes no name suffix.

## Binary derivations

Workspace binaries are separate derivations that link the member's library
crate when present plus its dependency closure. Binaries are discovered from
manifest `[[bin]]` entries, implicit `src/main.rs`, `src/bin/*.rs`, and
`src/bin/*/main.rs`, with manifest entries winning duplicates. Release and dev
binaries share discovery but use their respective profile flags and crate
variants. The platform default linker is used unless the toolchain or profile
selects one.

Optimized binary variants enabled through `[optimize]` reuse the same binary
discovery, resolved dependency closure, selected sources, toolchain, and
profile. The [optimization pipeline](../../OPTIMIZE/design/optimization.md)
adds training and profiling stages around that compilation and exports the
result in place of the release package.

## Linking

Every step that links uses the selected linker: binaries, unit and integration
tests, doctests, proc macros, `cdylib` and `staticlib` crate types, and build
scripts compiled by any builder, including check, clippy, and documentation
builds.

## Runtime dependencies

A binary override may declare runtime tool dependencies that the executable
invokes as subprocesses. The installed executable is wrapped so the declared
tools are prepended to its runtime `PATH`, and the wrapped derivation references
those tools in its runtime closure. Runtime dependencies do not change the
binary's compilation inputs.

## Assets

Crates publish local and forwarded asset directories in versioned metadata.
The Rust artifact tool visits the binary's dependency closure in sorted output
path order and traverses asset trees in sorted name order. Equal files at the
same relative path share one destination. Different contents or incompatible
file types fail with both sources and the path.

Workspace files fill gaps. Binary-local directories (`assets`, `static`,
`public` and configured names) override dependency and workspace files.
Explicit overrides under `assets/` take final precedence in declaration order.
The tool installs the result beside the executable at `$out/bin/<dir>` for
runtime discovery and at `$out/share/<bin>/<dir>` for package consumers.
Optimized binaries reuse both trees. Topcoat `asset!` declarations are indexed
and bundled as described in [Topcoat assets](topcoat-assets.md).

## Compressed crate artifacts

Crate outputs are compressed archives staged per compilation mode; see
[Crate archives and dependency staging](crate-archives.md).

## Checks

`<crate>:check` type-checks a workspace crate with `rustc --emit=metadata`.
`<crate>:test` compiles and runs unit tests and integration tests with
`rustc --test` and test overrides. Integration test binaries compile in
parallel before any runs. Execution also runs in parallel by default.
Each phase uses at most one job per build core. A member's `overrides.nix`
can set `test.parallelIntegrationTests = false;` to serialize execution.
After all runs finish, the builder prints `Running integration test <name>...`
and the combined output of each binary in file order, then lists all failures.
Each unit or integration binary has 900 seconds to finish, configurable with
`test.timeoutSeconds` (positive integer). On expiry the builder kills the
binary and reports its kind, name and time limit. Any failure fails the check.
Poll active children at intervals of 50 ms capped by the remaining deadline.
Timeout diagnostics name tests with a libtest long-running warning and
no subsequent result. Short deadlines can expire before any warning.

Only the running test binary receives `RUSTC_BOOTSTRAP=1` for libtest's
`--report-time -Z unstable-options`. The test builder uses a plain build of
`bloomery-test-runner` from a checks-disabled build-platform workspace.
This Rust runner measures execution with a monotonic clock, preserves
native pretty output including failure sections and parses result lines
before the failure sections. Each record is a single-line JSON object
after the literal prefix and space below.

- `@bloomery-test ` identifies a libtest result. Fields are `kind` (`unit` or
  `integration`), `binary` (crate or integration target name), `test` (full
  path), `status` (`ok`, `failed` or `ignored`) and `exec_time_ms` (zero for
  ignored tests).
- `@bloomery-test-binary ` identifies a binary run. Fields are `kind`,
  `binary`, `status` (`ok`, `failed` or `timeout`) and `wall_time_ms`.

Report wait4 user plus system cpu_time_ms per binary. Keep elapsed deadlines and support single-binary confirmation with the same builder.

Durations are numeric milliseconds with fractional precision. Timing data
stays in the build log. Successful runs install only `test-summary.txt`.

`<crate>:clippy` runs `clippy-driver` with
warnings denied by default. `<crate>:doc` builds rustdoc output.
`<crate>:doctest` runs rustdoc tests for library crates that may have documentation tests; a library without any gets no doctest derivation (see the output contract for what the scan judges, its one known gap and the settings that always keep the check).
`<crate>:unused-dependencies` compiles every target with rustc's
`unused_crate_dependencies` lint; see
[Unused dependency checks](unused-dependency-checks.md). All checks except
package checks share one dev-profile check graph; `<crate>:check`, clippy, and
documentation stage only dependency metadata from it, and package checks
consume full release crates. See [Check profile selection](check-profiles.md). Package checks reuse the release
crate and binary derivations and are generated only
when `checks.packages.enable` enables them. The exported package
derivations are the production build targets that the
[CLI build command](../../../CLI/BUILD/design/execution.md) materializes; an
optimized binary's package is its optimized derivation while its package check
stays on the release build. `workspace:lock` is a read-only
derivation that validates `Cargo.lock` and `bloomery.lock` consistency, member
presence, versions, and dependency completeness, and reports `bloomery sync`
as the repair.

## Lock validation

Member metadata used by `workspace:lock` is resolved through Cargo's package
field inheritance: when a member sets a `[package]` field such as `version` to
`{ workspace = true }`, the check uses the value from the root
`[workspace.package]` table. The resolved version is compared with the member's
`Cargo.lock` entry and appears in any mismatch report, so an inherited version
that matches passes and a mismatch reports readable versions.

## Shared integration program

A member can opt in with `test.singleProgram = true;`. Default and explicit
false select the ordinary derivations. Both runners accept `--single-program`.
Use the same compiler limit for separate targets and fallbacks.

Preserve literal inner documentation. Share plain relative helper paths
only within the crate and with stable child resolution. Keep symlinked
explicit paths separate. Preserve `#[allow(dead_code)]` on a shared helper
only when every declaration requests it. Compile eligible files as modules of one test
crate. Declare common helpers and their dependencies once at its root.
Keep original inputs available for separate compilation. Name each
excluded file and its reason. Retry a failed combined compilation separately
to report errors against the originating target.

List tests once. Select exact names for each file in its own process,
including empty files, ordinary replays and each soak or hunt seed. Remove
the enclosing module from libtest names and exclude other files from
filtered counts. Preserve the existing deadlines, ordering and records.
Code that requires stable `module_path!` or tracing targets leaves the
option disabled.

Accept booleans, positive file thresholds and the string `"verify"`.
Member settings take precedence over `checks.tests.combineFrom` (off by
default) and `checks.tests.verify`. Count visible `tests/*.rs` and
`tests/*/main.rs` in the evaluated test source, including fileset
outPaths. Keep unset, disabled and below-threshold derivation paths equal.
Never build a source to count it. If counting is unavailable, run separately
and log the reason when the build finds enough files to combine. Keep check names,
test names and duration keys stable across the threshold.
Give overrideAttrs one derivation with separate programs and ordinary
compiler steps, names and hooks. Replay and hunt retain the selected mode
and combined compilation inputs. Replay executes only the selected target.
Compare unconditional functions bearing any attribute whose final path
segment is `test` with the combined listing. Report missing names and compile affected files separately.
In verify mode build and run separate references for combined targets.
List skipped targets in the final summary of both run modes. Compare original listings, totals and identifiable
statuses in each pass. Match exact filters to the listing. Require a complete
libtest summary for each invocation including every soak seed. Check the
selected and filtered counts even when child output splits result lines.
On mismatch print the log and identify unconfirmed tests.

Resolve parent paths by module depth. Require root references to name a
declared shared helper. Preserve public helper visibility and remap rewritten
source paths for macro expansion. Keep targets separate on root aliases,
visible module identity, executable or argument access, startup attributes
and registration crate names in targets or helpers. Reject args_os and
current_exe except as method calls. Allow args for fields, definitions,
member access and visible local functions, parameters or let bindings.
A glob anywhere in the target, its helpers or macro input invalidates
local explanations for bare args. Allow super::* and globs from the
target's own modules only when their sources are free of other globs.
Never use local bindings to explain macro input containing use.
Reject imports and qualified uses of args. Reject macro path substitutions
adjacent to std, env or args and bare crate or super passed to any macro.
Recognize procfs executable literals. Reject unreadable syntax and report
each reason.

## Separate test runs

Enable one programs build and one test run with `checks.tests.separateRuns`
(default false). Prefer a member's boolean `test.separateRuns`. Keep ordinary
paths when disabled and ordinary execution outside Linux sandboxes.
Expose the programs and their file and test inventory on the check. Reuse
the build across seeds and replay. Keep programs out of cache uploads and
use their contents for output cutoff. Require matching manifest directories.
Preserve the writable source, test environment, core share, selectors and
timing records. Check every selected file and every test exactly once per
pass, including ignored results. Keep overrideAttrs on the ordinary form.

Validate combined programs before restoring names. For units and standalone
programs use original pass boundaries and the last summary per pass. Require
the listed total and reject unknown or duplicate parsed names. Child output
can split a result line or include its own summary.

Keep timeout, parallelism and test.runEnv in the run. Keep test.env in both
stages because env! and procedural macros can read arbitrary variables and
Nix needs the build inputs before compilation. Supply requested test.runTools
(cargo, rustc, cc) and diagnose missing commands before running tests.
Apply patches, configure and build hooks to compilation, check and install
hooks to execution and unpack hooks to both source copies.
