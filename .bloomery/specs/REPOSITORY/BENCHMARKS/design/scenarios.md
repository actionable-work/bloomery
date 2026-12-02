# Scenarios and mutations

## Scenario model

A scenario runs against every fixture group in every comparison mode unless it
limits itself with `fixtures`. A scenario is a named pair of
a baseline workspace state and a mutation applied to that state. Each scenario
declares:

- `id`: the scenario name used in commands and reports;
- `target`: the crate, manifest, or lock input the mutation edits, relative to
  the fixture workspace;
- `mutation`: the exact edit applied before a timed run;
- `affected`: the workspace members expected to rebuild; members a fixture
  does not contain are ignored for that fixture;
- `lock_changes`: the `Cargo.lock` packages the mutation may add or re-version,
  by name and version, plus whether a new workspace member may appear; and
- `variants`: whether the scenario is measured as a build or a check; and
- `fixtures` (optional): the fixture groups the scenario applies to.

Scenario targets without `fixtures` are fixture-agnostic: both groups expose
`crates/app`, `crates/util`, and `crates/util/tests/integration.rs`.

## Scenario catalog

Build variants time `packages.<system>.default`. Check variants time the
builder's full `nix flake check`.

| Scenario | Mutation | Affected | Variants |
| --- | --- | --- | --- |
| `no-change` | none | none | build, check |
| `member-source` | nonce edit to `crates/app/src/main.rs` | `app` | build, check |
| `member-dependency-source` | nonce edit to `crates/util/src/lib.rs` | `util` and its dependents | build, check |
| `registry-dependency` | change the `[workspace.dependencies]` `itoa` version | `itoa`, its registry dependents, and every member using it | build, check |
| `member-add` | add a new workspace member and wire it into `app` | `app` and the new member | build |
| `test-source` | nonce edit to `crates/util/tests/integration.rs` | `util` tests only | build, check |
| `transitive-dependency` | re-version `clap_lex` in `Cargo.lock` only; `standard` fixture | `clap_lex`, `clap_builder`, `clap`, and `app` | build, check |

`no-change` establishes evaluation and warm-store overhead. `member-source`
isolates single-crate incrementality. `member-dependency-source` measures a
change to a workspace member used as a dependency. `registry-dependency`
measures external dependency invalidation. `member-add` measures graph growth. `test-source` measures whether a change no
package can observe leaves the package cached and reruns only the affected
tests. `transitive-dependency` measures a registry change with a small blast
radius, separating per-crate dependency builds from shared dependency layers;
the `simple` fixture has no transitive registry crates, so it is skipped there.

## Mutation contract

Mutations are deterministic and confined to their declared target. A mutation
must not change the Cargo profile, feature selection, linker, target platform,
or any dependency outside its declared target.

Preparation, not the timed command, applies every mutation. Source mutations
append a unique nonce comment and the added member gets a unique name, so their
mutated derivations are new. Registry-lock mutations run `cargo update
--package <name> --precise <version>` for the one package their `lock_changes`
declare. The external dependency scenarios change a registry version and delete the changed derivations from the store, keeping
fixed-output source fetches and all unchanged dependency artifacts cached. No
timed build can reuse a cached result. The baseline reset removes the previous
mutation before the next preparation.

Preparation restores the baseline workspace, applies the mutation, and
regenerates every derived input before the next timed run:

- `Cargo.lock`, resolved minimally so only the declared `lock_changes` differ
  from the baseline, and `bloomery.lock`;
- generated Nix for the builder being measured, when it is cargo2nix or
  crate2nix; and
- any builder-specific lock or generated file.

A regenerated lock that differs from the baseline outside `lock_changes` fails
preparation.

Preparation is untimed; the timed command performs only the build or check. The
report records which preparation steps ran for each scenario.

## Check scenarios

Check variants run the builder's complete check suite for the mode, as listed
in [Comparison modes](modes.md):

- Bloomery runs its individual per-crate package, test, clippy, doc, and doctest
  checks.
- crane, naersk, and rustPlatform run workspace-level derivations.
- cargo2nix and crate2nix run per-member test derivations.

The measured quantity is the full check wall time after the scenario mutation,
including Nix evaluation and realization of the checks that the mutation
invalidates.
