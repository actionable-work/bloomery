Put `overrides.nix` beside a member's `Cargo.toml`. Paths such as `./fixtures` then refer to that crate.

## Keep Rust test edits local

Nix tracks the selected files before Rust evaluates `#[cfg(test)]`. Editing an inline assertion in `src/lib.rs` changes the library input and can rebuild its consumers. For members with default sources, choose the narrowest scope that gives the test the access it needs.

| Need | Put the code or data in | Override |
| --- | --- | --- |
| Public API coverage | `tests/behavior.rs` | None |
| Helpers shared by integration binaries | `tests/common/mod.rs` | None |
| Access to private items | `src/tests.rs` | `testOnlyFileset` |
| Extra test data outside the selected tree | `fixtures/` | `test.fileset` |

Integration tests use the public API. With Cargo's default discovery, each top-level `tests/*.rs` file becomes a separate binary. For a larger suite, declare case and helper modules once in `tests/behavior/main.rs` to avoid compiling helpers and linking a program for each file. Isolate tests that capture process-wide logs in a separate binary. A file named `tests/common.rs` would create an extra test binary.

### Test private code

Keep the declaration in `src/lib.rs` and put the cases in `src/tests.rs`.

```rust
#[cfg(test)]
mod tests;
```

For a single test module use `{testOnlyFileset = ./src/tests.rs;}` in `overrides.nix`. If the module also has helpers under `src/tests/` and reads data in `fixtures/`, select just those inputs.

```nix
{lib}: {
  testOnlyFileset = lib.fileset.unions [./src/tests.rs ./src/tests];
  test.fileset = ./fixtures;
}
```

`testOnlyFileset` removes the declared files from default production sources. Tests and unused-dependency checks keep them. `test.fileset` adds fixtures to those checks and leaves the production selection unchanged. Files already under `tests/` need no fixture override.

Declare only files unused by production code, macros and build scripts. Bloomery rejects overlaps with the manifest, production entry points and declared build script inputs. Check indirect reads such as `include_str!` yourself. A custom `src` or `fileset` replaces the default selection and cannot be combined with `testOnlyFileset`.

### Verify the boundary

Take a baseline **after** moving tests and setting the override. That initial change can rebuild the library and its consumers. Compare the `drvPath` of the crate's test check and a production package that depends on the crate. For example, in Bloomery's own checkout on x86-64 Linux, run these commands before and after editing a case in `packages/rust/libs/docs/content/tests/`.

```bash
nix eval '.#checks.x86_64-linux."bloomery-content:test".drvPath'
nix eval '.#packages.x86_64-linux.bloomery-docs.drvPath'
```

Only the first path should change. If neither changes, confirm that Nix sees the file and the test binary includes it. If both change, look for a whole source directory passed through an override or a build script. The crate's `:unused-dependencies` check and workspace-wide checks such as formatting may also change. Run `bloomery check` to validate the result.

---

## Scope custom Nix checks

In a custom check, `${self.outPath}/checks/run.py` makes the entire checkout an input. Use `${./checks/run.py}` for a standalone script. If it resolves paths relative to itself, select it and its fixtures together with `lib.fileset.toSource` and run it from that filtered tree. Pass additional guides or executables only to the cases that read or invoke them.

## Anatomy of an `overrides.nix`

An `overrides.nix` file can be an attribute set or a function that takes arguments such as `pkgs` and `lib`.

```nix
# packages/my-app/overrides.nix
{ pkgs, ... }: {
  # Custom compilation and documentation flags
  rustcFlags = [ "-Ctarget-cpu=native" ];
  rustdocFlags = [ "--html-in-header" "./header.html" ];

  # Native C system dependencies
  nativeBuildInputs = [ pkgs.pkg-config ];
  buildInputs = [ pkgs.openssl pkgs.zlib ];

  # Keep fixtures out of the application package.
  test.fileset = ./fixtures;
  test.timeoutSeconds = 900; # positive seconds per unit or integration binary

  # Native framework asset aggregation
  assets = [ ./data.json ];
  assetDirs = [ "templates" "styles" ];

  # Environment variables for build & runtime
  env = {
    APP_ASSETS_DIR = "./assets";
  };

  # Override active features for this crate
  features = [ "default" "extra-feature" ];

  # Per-crate binary profile overrides
  profile = {
    optLevel = 3;
    lto = "thin";
  };
}
```

---

## Isolate concurrent cases

Give each test its own temporary directory and data. For local services, bind to port zero, keep the listener open and wait for a readiness signal with a deadline. Configure the child process's working directory and environment without changing them for the test runner.

Rust integration binaries can run concurrently. If an external resource must be shared, `test.parallelIntegrationTests = false;` serializes those binaries within one crate. Cases inside each binary and other crates can still run concurrently.

## Compile integration tests together

Combining is off by default. To verify every crate with at least four
integration files, add this table to `.bloomery/config.toml` and run
`bloomery check`.

```toml
[checks.tests]
combineFrom = 4
separateRuns = true
verify = true
```

Remove `verify` after comparison to run only the selected programs. Remove
`combineFrom` to turn off workspace combining. Bloomery counts visible
`tests/*.rs` and `tests/*/main.rs` in each crate's selected test source.
This includes files selected by a crate's fileset. If Bloomery cannot count
the files without building the source, it logs this and runs them separately.

With other inputs fixed, leaving combining unset, turning it off and staying
below the threshold give the same derivation path. This update changes the
shared test runner, so every crate’s tests run once after the update.

A crate’s `test.singleProgram` takes precedence over `combineFrom` and `verify`. Use
`test.singleProgram = 4;` for a local threshold or `test.singleProgram = false;`
to opt out. Check names, test names and duration keys stay the same.
Calling `overrideAttrs` on a crate test check always gives the wrapper
separate programs with the usual compile hooks and `_test_*` names.

Set `checks.tests.separateRuns = true` to reuse compiled tests during replay
and hunting in Linux sandboxes. The default is false. A member can override
it with `test.separateRuns = true;` or `test.separateRuns = false;`. The test
check exposes `programs` and `testManifest`. Runs use a writable source copy.
Executable symlinks resolve to the read-only programs in the Nix store.
Keep separate runs disabled on hosts without sandboxing.

Declare commands a test invokes with `test.runTools = [ "cargo" "rustc" "cc" ];`.
Select only the commands you need. Cargo metadata also needs rustc.
Requesting rustc sets `RUSTC`. A missing requested command fails the check.
Separate runs omit the compiler toolchain by default.

Changes to `test.timeoutSeconds`, `test.parallelIntegrationTests` and
`test.runEnv` reuse the separate programs. Use `test.runEnv.MODE = "fast";`
for a value read only at runtime. Keep values used by `env!` in `test.env`,
which affects compilation and execution. In ordinary mode the two stages
share both environments. Values in `test.runEnv` take precedence at runtime.

Both derivations unpack fresh source and run the unpack hooks. Patches,
configure hooks and build hooks apply only to the programs build.
`preCheck` runs after all programs have compiled, in the run's source copy.
`postCheck` and the install hooks also run only there.

Before enabling this for a crate, set `test.singleProgram = "verify";` in its
`overrides.nix` and run the crate's test check once. This runs eligible tests
twice, comparing names and statuses with separate programs. A missing, extra
or changed result fails the check. Check the `Verification summary: skipped` line
before removing `verify`. A passing run only proves that the listed files
passed separately. They skipped comparison. Every combined run checks its own listing
against the selected tests and their results.

For a crate with many integration files that import the same helpers, add
`{ test.singleProgram = true; }` to the member's `overrides.nix`, or set
`overrides.my-crate.test.singleProgram = true;` in the workspace.
Bloomery compiles compatible files together and shares modules
such as `tests/common/mod.rs`. Each file still runs in a fresh process with
its own timeout, test names and results, including during soak and hunt runs.

Bloomery logs a file and reason when it needs a separate program, for example
when a file has crate-level attributes or uses `crate::` outside shared helpers.
For unconditional functions, Bloomery checks any attribute ending in the
path segment `test`, including `#[test]` and `#[tokio::test]`. If a macro
renames a test or the combined listing omits it, Bloomery logs the missing
name and compiles that file separately.
If the shared build fails, Bloomery retries the original files individually
so compiler errors identify the affected target.

Bloomery keeps files separate for visible uses of `module_path!()`, crate
aliases, process arguments, executable lookup, startup attributes and known
registration macros such as `inventory::submit!`. It remaps generated paths
so dependency macros using `file!()` can find saved failures beside the source.

A dependency used by one file can install a global allocator or run startup code
that affects every file in the combined program. Run `verify` again after adding
such a dependency or crossing the file threshold.

The planner reads source before macro expansion. Dependencies, renamed
crates and generated code can hide startup hooks, self-invocation or tracing
targets that depend on module paths. Leave `test.singleProgram = false;`
when those affect behavior. Shared helpers can change unused-code warnings,
and a shuffle seed can produce a different order across modes. Reproduce
failures with the same setting.

## Native Framework Asset Pipeline

Bloomery automatically detects and forwards static assets for Rust web, GUI, and game engines (such as Topcoat, Dioxus, Bevy, and Leptos):

- **Default Directories**: Standard directories named `assets/`, `static/`, and `public/` in library or binary crates are automatically discovered and installed under their own names in `$out/bin/` and `$out/share/<bin>/`.
- **Custom Asset Directories (`assetDirs`)**: Declare custom directory names to collect from the crate source (e.g. `assetDirs = [ "templates" "fonts" ];`).
- **Explicit Assets (`assets`)**: Provide explicit path expressions or derivations to bundle (e.g. `assets = [ ./config.toml pkgs.my-data ];`).
- **Downstream Aggregation**: Libraries propagate their assets transitively; the final binary derivation merges upstream library assets with its own crate assets.

Dependencies merge in sorted output-path order. Identical files share a
destination. Conflicting contents or types fail the build before overrides.
Rename one source and update its references. Workspace files fill gaps,
binary-local files override them and explicit assets win in declaration order.

---

## Override Precedence & Merging

Overrides are merged automatically with the following precedence:

1. **Default built-in sys-crate overrides** (e.g. `openssl-sys`, `sqlite3-sys`, `libpq-sys`, `zstd-sys`, `libgit2-sys`, `libssh2-sys`, `bzip2-sys`, `lz4-sys`, `ring`, `curl-sys`, `libudev-sys`, `prost-build`).
2. **Colocated `overrides.nix`** files discovered next to member `Cargo.toml` files.
3. **Flake-level explicit `overrides`** passed to `mkFlake`.

> [!TIP]
> Both hyphenated (`openssl-sys`) and underscored (`openssl_sys`) override identifiers are recognized and normalized automatically.
