Bloomery maps Cargo semantics into a native Nix derivation graph. Understanding its architecture clarifies how hermetic builds and zero-IFD locking achieve unmatched speed.

---

## Zero-IFD Feature Resolution

In traditional Nix-Rust tools, determining which optional features and dependencies are active often triggers an Import-From-Derivation (IFD), forcing Nix evaluation to pause and launch a builder process:

1. `bloomery sync` reconciles `Cargo.lock`, queries Cargo's resolved metadata, and produces `bloomery.lock` in the root workspace and its recursively configured sub-flakes. Use `bloomery sync --update` to upgrade Cargo dependencies and Nix flake inputs across that tree. Obtain the CLI with `nix run github:actionable-work/bloomery#bloomery-wrapped -- sync` or add the Bloomery package to your development environment.
2. `bloomery.lock` captures:
   - Activated features per crate
   - Exact resolved runtime dependencies
   - External library and build-script targets, proc-macro flags and editions
   - SHA-256 digest of `Cargo.lock`
3. During evaluation, `mkFlake` reads `bloomery.lock` via pure `builtins.fromTOML` with zero IFD. Lock validation is read-only; repair it by rerunning `bloomery sync`.

---

Nix resolves manifest inputs and implied features during evaluation. Missing
external target metadata stops evaluation. Run `bloomery sync` even when
the Cargo lock digest matches. Rust tools stage dependencies and package
archives. The unused dependency analyzer interprets compiler evidence, and
Rust policy checks evaluate vulnerabilities and licenses at build time.
The builder tools are selected lazily and shared across compatible fixtures.

Bloomery lock version 5 records local package manifest hashes and the exact
directory of each Git dependency (`git-subdir`, with `.` for the checkout root).
After upgrading, run `bloomery sync` and commit the regenerated locks, even
for earlier v5 locks. Git builds use the entire pinned package subtree,
including README files, symlinks and build inputs such as `proto/`, except
nested members, `target/` and `.git`. Keep links within that subtree.
Use `overrides.<name>.src` or `fileset` to replace the selection.

Edition, target, feature and dependency edits can invalidate metadata even
when `Cargo.lock` stays unchanged. A stale manifest fails `bloomery check`
through the `workspace:lock` check and blocks member builds. By default,
run `nix develop . --command bloomery sync` to recover. Only strict mode
(`checks.throwOnOutOfDate` in Nix, `checks.lockFreshness.enable` in TOML)
rejects stale manifests at evaluation. In strict mode use a standalone CLI.

Default member sources separate integration tests under `tests/` from production. Files in `src/` participate in production even when Rust compiles their module only under `#[cfg(test)]`. The `testOnlyFileset` override can exclude separate private test modules from production while keeping them in tests and unused-dependency checks. See **Colocated Overrides** for the selection rules and a worked example.

For workspace members using `#![doc = include_str!("../README.md")]`, set
`readme = "README.md"` under `[package]`. Other crate-root prose requires
an explicit fileset. Use regular files under a member’s `src/` or supply
an explicit `src` override for symlinked trees.

Default member builds regenerate `Cargo.toml` without dev dependencies,
tests, examples or benches. Tests and unused dependency checks keep the
original file. Doctests still link their resolved dev dependencies.
Library builds omit `src/main.rs`, `src/bin/` and separate binary entrypoints.
Bloomery compiles build scripts with their sibling Rust modules, then runs
them against the selected crate tree. Even a binary edit can rerun a script
and invalidate its library. Bloomery ignores `rerun-if-changed` hints.

For `include!("src/cli.rs")`, `#[path]` modules or embedded data in
`build.rs`, add crate-relative compile inputs in the Nix overrides.

```nix
overrides.my-crate.buildScript.extraSources = [ "src/cli.rs" "schema.json" ];
```

This keeps the projected manifest and library selection intact. If a library
includes binary sources or code reads the original manifest bytes, supply
an explicit `fileset` or `src` override that includes those inputs.

## Release selection and yank status

The sync command uses Cargo's crates.io sparse index and requests version
timestamps once per package name from crates.io. With `CARGO_NET_OFFLINE=true`
it uses the locally cached sparse index, including its publication timestamps.
Refresh the index before relying on offline data. Missing release data fails sync.

For `bloomery sync --update` and `bloomery sync --update rust`, start with
Cargo's resolution. Retry precise pins until every new crates.io release is
eligible. Cargo validates incoming constraints. A release exactly at the
deadline qualifies. A recent version already in the lock can remain.
Prereleases require an existing prerelease pin. Git, path and flake inputs
are unaffected.

Set `sync.cooldownDays` to the number of days before today's UTC midnight
(default 7, zero disables), and `sync.cooldownExempt` to an array of crate names.
Override the age with `--cooldown 2d`, `--cooldown 12h` or `--cooldown 0`.
Use `--cutoff 2026-02-03T00:00:00Z` to supply the final inclusive RFC3339
instant directly. Human output and JSON `result.held_back` list current,
newest and eligible releases with publication times.

Version 6 of `bloomery.lock` records `published` and `yanked`. The optional
`checks.yanked.enable` policy uses the snapshot from the last sync without
network access. Templates enable it. Omitted checks are disabled and
`bloomery config upgrade` recommends enabling them. Update a yanked pin or
record a narrow exception with a reason.

```toml
[checks.yanked.exceptions]
"example@1.2.3" = "Waiting for the upstream compatibility fix"
```

## Per-Crate Derivation Graph

Every crate in `Cargo.lock` is compiled by `builderCrate` into a dedicated Nix store derivation:

```
crates.io tarball (.crate)
         │
         ▼
  [builderCrate] ──> /nix/store/...-crate-0.1.0/lib.tar.zst
         │                                       /nix-support/meta.json
         ▼
  [builderBin]   ──> /nix/store/...-binary-0.1.0/bin/binary
                                                 /nix/store/...-binary-0.1.0/bin/assets/
```

- **Metadata Propagation**: Each compiled crate emits a `nix-support/meta.json` document with version 1, crate and package names, archive paths, primary members, link flags and asset directories. Sys-crate metadata lives in `nix-support/build-script.json`.
- **Transitive Closure**: Each crate lists the crate outputs a consumer must stage in `nix-support/deps-closure`. Builders extract each listed archive once, in parallel, so `rustc` resolves indirect dependencies without re-scanning the tree.
- **Split Archives**: Crates publish compile-time artifacts (`.rmeta`, proc-macro libraries, native libraries) in `meta.tar.zst` and linkable `.rlib` outputs in `lib.tar.zst`. Compilations that do not link stage only the metadata archives. Archives are byte-reproducible.

---

## Modern Build Script Directives

A shared Rust runner compiles and executes host scripts in the sandbox.
Consumers with identical inputs reuse the script output. A nonzero exit or
an error directive fails the build. Check stderr and supply missing tools
or files through the member override. Both `cargo:` and `cargo::` work.

- `cargo::rustc-cfg=...` (propagated to rustc `--cfg`)
- `cargo::rustc-link-lib=...` (propagated to rustc `-l`)
- `cargo::rustc-link-search=...` (propagated to rustc `-L`)
- `cargo::rustc-env=...` (exported to compilation environment)
- `cargo::rustc-flags=...` (parsed into compiler arguments)
- Sys-crate `DEP_<LINKS>_<KEY>` (propagated to dependent build scripts)

---

## Native Framework Asset Aggregation

Modern Rust GUI, game, and web frameworks (such as Topcoat, Dioxus, Bevy, or Leptos) often package static assets like CSS, images, shaders, or client bundles directly inside library crates. Traditional Nix builders drop these assets when linking binary derivations unless complex custom derivation hooks are manually authored.

Bloomery solves this natively inside `builderCrate` and `builderBin`:

1. **Automatic Library Export**: When a library crate contains `assets/`, `static/`, or `public/` directories, `builderCrate` installs them into the crate derivation and lists their names in `nix-support/meta.json`.
2. **Binary aggregation** reads asset directories from dependency metadata in sorted crate output path order. Each directory is installed beside the executable and under `$out/share/<binName>/`. Identical files merge. If two dependencies provide different files at the same path, move one into a distinct subdirectory and update its references.
3. **Overrides** apply after the dependency merge. Workspace files fill gaps, binary-local files take precedence, and explicit entries such as `assets = [ ./data.txt ];` win last. Use `assetDirs = [ "templates" ];` to publish a custom directory.
4. **Zero-Configuration Serving**: Binary executables can find their bundled assets alongside their executable path (`std::env::current_exe().parent().join("assets")`) in development and production alike.
5. **Topcoat Bundles**: Each crate derivation indexes the files its Topcoat `asset!` declarations resolve to by asset ID, including files its build script generates in `OUT_DIR`. `builderBin` resolves every declaration in the executable through those indexes and writes content-hashed files plus a Topcoat `manifest.toml` into `$out/bin/assets/`, failing the build on any declaration it cannot resolve.
6. **Native Tailwind**: Build scripts that depend on `topcoat` with its `tailwind` feature get nixpkgs `tailwindcss_4` on `PATH` and `TAILWIND_CLI` set, in builds and in the development shell. Select it with `topcoat::tailwind::BuildConfig::new().executable_env("TAILWIND_CLI").render()`.

---

## Admission daemon

Several `bloomery check` runs on one machine each spawn Nix evaluation workers
and submit builds through the shared host Nix daemon, so together they can
oversubscribe memory and CPU. `bloomery daemon` is an opt-in, machine-wide
admission coordinator. It runs no user code, evaluates nothing, and never
touches the Nix store; it only grants and reclaims weighted leases. Clients set
`BLOOMERY_DAEMON_SOCKET` to join and ask permission before starting each
evaluation worker and before submitting each batched build. An admitted build
grant sizes its invocation through an explicit `--max-jobs` flag, so the
machine caps count real job units instead of trusting each run's Nix
configuration. The daemon admits only while Linux PSI memory pressure and
MemAvailable stay within configured thresholds under machine caps, fairly
across running checks keyed on peer credentials with reserved minimum leases,
and reports leases, queue, and pressure through `bloomery daemon status`. A
client that loses the daemon reconnects with backoff rather than falling back
permanently. A NixOS module packages the daemon as a socket-activated service
with a socket group for containers that share the host Nix daemon.

To opt in for one check, set the socket path for that command. For example,
use the following command on a host with the socket at `/run/bloomery/daemon.sock`.

```sh
BLOOMERY_DAEMON_SOCKET=/run/bloomery/daemon.sock bloomery check
```

Bloomery can read a strict catalog or plan directly from its Nix derivation
after verifying the locked flake identity, settings and requested attribute.
With protocol 1.2 or later and verified peer credentials, concurrent misses
for the same user and record wait for the first evaluation. Each client
validates the record again after admission and evaluates if needed. Bloomery
still checks store validity and runs the selected static policies.

A connected check can also reuse Rust analysis from prior runs in the same
workspace. Each run reads the current source bytes and checks each requested
analysis against its policy. A change to a file invalidates that file's facts.
A change to the Clippy allowlist leaves the health metrics reusable. Module
resolution, Cargo discovery and final scores use the current workspace.

Rust facts stay in the user's private `$XDG_RUNTIME_DIR/bloomery-rust-v1`
directory. They can include token spellings, test names and source locations.
The cache is bounded to 128 MiB of entries per user. The daemon receives
neither code nor analysis results. Without a private runtime directory or a
live connection at startup, checks share Rust work only within one command.

---

## Repository Internals

The Bloomery repository is itself a Rust workspace, a reusable Nix library, and a repository-local specification tree. Each specification feature maps to the code that implements it:

| Spec feature | Implementation |
| --- | --- |
| `CLI/INTERFACE` | `packages/rust/bins/cli`, `packages/rust/libs/cli/cli-app`, `cli-parser`, `cli-types`, `cli-output` |
| `CLI/INIT` | `packages/rust/libs/cli/init` |
| `CLI/BUILD` | `packages/rust/libs/cli/build-command`, `nix` |
| `CLI/CHECK` | `packages/rust/libs/cli/check-command`, `check-*`, `nix`, `packages/rust/libs/shared/check`, `glob` |
| `CLI/DISK` | `packages/rust/libs/cli/disk`, `nix` |
| `CLI/REVIEW` | `packages/rust/libs/cli/review` |
| `CLI/SKILL` | `packages/rust/libs/cli/cli-app/src/commands/skill.rs` |
| `CLI/SPEC` | `packages/rust/libs/cli/spec` |
| `CLI/CONFIG` | `packages/rust/libs/cli/config` |
| `CLI/DAEMON` | `packages/rust/libs/cli/daemon`, `daemon-client`, `daemon-config`, `daemon-status` |
| `CLI/SYNC` | `packages/rust/libs/cli/sync` |
| `PARSER/CONFIGURATION` | `packages/rust/libs/shared/config-model` configuration loading, `packages/rust/libs/shared/policy-model` check policies and `packages/rust/libs/shared/schema` catalog and policy types |
| `PARSER/REQUIREMENTS` | `packages/rust/libs/shared/spec-model` requirement records and `packages/rust/libs/shared/model` workspace context |
| `PARSER/SCANNING` | `packages/rust/libs/shared/evidence`, `packages/rust/libs/shared/health-metrics` and `packages/rust/libs/shared/scanning` compatibility exports |
| `PARSER/WORKSPACE` | `packages/rust/libs/shared/workspace`, `glob` |
| `NIX/SOURCES` | `lib/workspace/sources.nix` and the builder filesets |
| `NIXLIB/FLAKE` | `lib/mk-flake.nix` and `lib/modules/` |
| `NIXLIB/GRAPH` | `lib/builders/` and `lib/workspace/` |
| `NIXLIB/OPTIMIZE` | `lib/builders/optimize.nix` |
| `DOCS/CONTENT` | `packages/rust/libs/docs/content` |
| `DOCS/UI` | `packages/rust/libs/docs/ui` |
| `DOCS/SERVER` | `packages/rust/bins/docs` and `packages/rust/libs/docs/docs-server` |
| `DOCS/CONSISTENCY` | `packages/rust/libs/docs/consistency` and `nix/checks/validate-docs-consistency.nix` |
| `REPOSITORY/LAYOUT` | `.bloomery/specs/`, `.bloomery/docs.manifest.toml`, and `lib/repository-layout.test.nix` |
| `REPOSITORY/BENCHMARKS` | `benchmarks/` |

## Exporting agent skills

Run `bloomery skill export` anywhere to preview the embedded Markdown. Each
workflow has its own skill so an agent can load just the instructions it needs.

- `bloomery-checks` covers verification, failure logs, timings, budgets and flakes.
- `bloomery-nix-checks` covers module isolation, Billet validation and profiling.
- `bloomery-specs` covers requirements and test traceability.
- `bloomery-testing` covers test design, isolation, property tests and parallel cases.
- `bloomery-workspace` covers crate boundaries, dependencies, locks and configuration upgrades.

Choose your agent's skills directory explicitly, for example
`bloomery skill export --out .agents/skills`. This writes one
`<skill-name>/SKILL.md` per workflow. Review local edits before refreshing
with `bloomery skill export --out .agents/skills --force`. Existing documents
block the entire export by default. Use `--json` for preview content or
written paths.

## Tests that need a service

Use `bloomery test-service ./service-package -- cargo test` with a built
package containing a single executable under `bin` or pass the executable
itself. Hidden wrapper files are ignored and symlink names are preserved.
Use a noninteractive command. If terminal input stops its process group,
Bloomery terminates the command and reports the reason. The command keeps its working directory and exit status. Bloomery
cancels startup on HUP, INT, QUIT or TERM and forwards those signals to a running command. Use `--timeout 90` before the separator
to change the readiness deadline in seconds (default 60).

The foreground program starts in an empty directory. Bind an available
port, keep the listener open and flush a single JSON line such as
`{"TEST_PORT":"12345"}` to stdout when ready. Names must match
`[A-Za-z_][A-Za-z0-9_]*`. Use unique names, string values without NUL and
a line of at most 1 MiB. Write diagnostics to stderr and keep values private.
On failure, Bloomery shows stderr with announced values replaced by
`[redacted]`, including strings in malformed announcements. Exit successfully
on stdin EOF. A nonzero exit or a stop taking more than ten seconds fails
the run. A failing command keeps its own exit code.

Test services require Linux or macOS. A supervisor closes stdin even if the
runner dies. Within ten seconds it kills the remaining group members and
the foreground service, even if the service changed groups. On Linux the
supervisor also adopts and reaps children that start another session.
On macOS keep every child in the service group.

If the supervisor is killed with SIGKILL, the runner closes its socket and
fails the run immediately. Service children can survive on either platform.
The foreground service dies on Linux and can survive on macOS.

If the runner is killed with SIGKILL, the test command keeps running.
Have the command clean up its own background processes. They survive a
normal end of the run.

Enable `checks.tests.forbidIgnored` to reject Rust ignore attributes,
including those inside macros and conditional attributes. This opt-in
source check skips `vendor` directories and flags missing-variable guards
that return directly or print before a bare return or `return Ok(())`.
It has no exception list.
