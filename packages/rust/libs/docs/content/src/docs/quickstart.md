## Zero-Boilerplate with `mkFlake`

For a workspace without Rust, run `bloomery init my-project --template nix`.
The template includes specifications and a traced Nix check. Without a root
`Cargo.toml`, `bloomery sync` skips Rust locks and `bloomery check` runs formatting,
specification checks, general static checks and Nix checks. Add a root package or
workspace and run `bloomery sync` to activate Rust support with the same config.

For Rust workspaces, `bloomery.mkFlake` sets up complete packages, runnable apps, check suites, and development shells with just a few lines of Nix:

```nix
# flake.nix
{
  description = "My Rust Application";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    bloomery.url = "github:actionable-work/bloomery";
  };

  outputs = { nixpkgs, bloomery, ... }:
    bloomery.mkFlake {
      inherit nixpkgs;
      root = ./.;
    };
}
```

> [!TIP]
> `mkFlake` automatically searches default systems (`x86_64-linux`, `aarch64-linux`, `aarch64-darwin`) and exports standard flake attributes:
> - `packages.${system}.<name>`, optional `packages.${system}.<crate>:lib`, and `packages.${system}.default` when a binary exists
> - `apps.${system}.<name>`, `apps.${system}.<name>:dev`, `apps.${system}.<crate>:doc`, and `apps.${system}.default` when a binary exists
> - `checks.${system}.<name>:<test|clippy|doc|doctest>` and `checks.${system}.workspace:lock`; run `bloomery check` directly to combine static specification validation and selected Nix checks.
> - `devShells.${system}.default` (with `rustc`, `clippy`, `cargo`, and the Bloomery CLI)

> [!IMPORTANT]
> `mkFlake` requires `.bloomery/config.toml`. Create it next to `flake.nix`:
>
> ```toml
> version = 4
>
> [build]
> libPackages = false
> devPackages = true
>
> [build.profile.release]
> optLevel = 3
> lto = "thin"
> codegenUnits = 1
>
> [build.toolchain]
> linker = "lld"
>
> [checks]
> enable = true
>
> [checks.crates]
> enable = true
> ```
>
> Every workspace setting lives in `config.toml`; `mkFlake` receives only
> `nixpkgs`, `root`, an optional `systems` list, an optional `overrides` set,
> and an optional `extraOutputs` callback.

---

## Configuration Tables

All build settings are read from `.bloomery/config.toml`:

| Table | Purpose |
| --- | --- |
| `[build]` | Source paths, member selection, `profileName`, `libPackages`, `devPackages`, `unify` |
| `[build.toolchain]` | `rustc`, `clippy`, `cargo`, `lld`, `mold`, `stdenv`, and `linker` |
| `[build.profile.release]`, `[build.profile.dev]`, `[build.profile.test]` | Optimization, LTO, codegen units, panic, strip, debug info, CPU target |
| `[build.flags]` | Extra `rustc`, `test`, `clippy`, `doc`, and `doctest` flags (no codegen settings) |
| `[devShell]` | `enable`, extra `packages`, and `shellHook` |
| `[checks]` | Global `enable`, check `profile` and extra seeded Rust passes via `soak` |
| `[checks.slowTests]` | Literal wait threshold and Playwright source roots |
| `[checks.allowIFD]` | Reasons for individual checks to build during planning |
| `checks.allowWorkspaceIFD` | Reason to permit evaluation builds for the entire workspace |
| `[checks.testDuration]`, `[checks.evalCost]` | Execution and evaluation budgets |
| `[features]` | `cratesIoIndex` |

Package-valued settings are written as nixpkgs attribute paths (for example
`linker = "mold"` or `packages = ["rust-analyzer"]`); path-valued settings are
relative to the workspace root. Per-crate overrides stay in Nix: pass them to
`mkFlake` through the `overrides` argument or place an `overrides.nix` next to a
crate's `Cargo.toml`.

---

## Synchronizing Lockfiles

Bloomery resolves crate features and dependency edges without Import-From-Derivation (IFD). Use the Bloomery CLI package to reconcile Cargo manifests and generate `bloomery.lock`:

```bash bloomery-cli
nix run github:actionable-work/bloomery#bloomery-wrapped -- sync
```

This runs Cargo's normal workspace resolution, preserving compatible locked versions where possible. Request upgrades explicitly with `--update=rust`, `--update=nix`, or bare `--update` to update all applicable ecosystems. Sync requires `cargo`; it requires `nix` only when updating a flake. It requires `.bloomery/config.toml` and does not create or edit it.

The `check`, `review`, and `sync` commands all accept the same `--json` flag for machine-readable output. Human-readable output is colorized when writing to a terminal and respects `NO_COLOR`.

Failure logs now appear in CI job output by default. In public CI, use
`bloomery check --no-failure-details` to avoid publishing sensitive logs.
A failed text summary includes details when `CI` is nonempty except for
`0` or `false` (case-insensitive). Use `bloomery check --failure-details`
locally. JSON and exit codes are unchanged.

The first 20 failures each show up to 400 display lines and 64 KiB,
keeping the newest lines. Set positive integers `failureDetailsLimit`,
`failureDetailsLines` and `failureDetailsBytes` under `[checks]` in
`.bloomery/config.toml`. Override them for one run with
`--failure-details-limit`, `--failure-details-lines` and
`--failure-details-bytes`.
Follow truncation hints while the runner still has the retained cache.

In CI, with redirected stderr or with `TERM=dumb`, `bloomery check` prints
plain progress to stderr at each stage, every 30 seconds and at completion.
Set `BLOOMERY_PROGRESS_INTERVAL` to whole seconds or `0` to silence these lines.
Interactive terminals keep the live status line. `--json` suppresses both modes.

Run `nix run .#bloomery:dev -- check` to validate specifications and execute selected Nix checks. Check retains results and logs in a private workspace-scoped cache outside the repository; logs may contain sensitive build output and remain until you delete the cache. Use `check list`, `check failures`, and `check details` to discover checks and page through retained results without rerunning them.

Commit the generated `Cargo.lock` (if newly created), `bloomery.lock`, and any selected `flake.lock` update to version control.

---

## Running and Checking

Build and run your default binary executable:

```bash
nix run .
```

Use `bloomery check` for static validation, policy findings and retained
diagnostics alongside the Nix suite. To run only the flake checks:

```bash
nix flake check
```

Or drop into an isolated shell with preconfigured `rustc`, `cargo`, and dev tools:

```bash
nix develop
```

Use `bloomery check list` to pick IDs and iterate with a selector such as
`bloomery check --check '*:test'`. Finish a related batch with one full
`bloomery check`. Verify the final `✓ passed` summary even if a wrapper
returns success.

### Design for short checks

Keep binaries thin and unit test decisions in small libraries. If a crate
approaches a health limit, extract one responsibility with its tests. To
limit rebuilds, keep specialized dependencies out of shared libraries.
Review the new consumers before accepting an intentional increase in blast
radius.

Use a process for signals and a VM for kernel behavior. Put independent
system scenarios in separate derivations so each can run and cache separately.
In unit tests, control time and wait for events. Force the order behind a
flake and fix the cause even if a replay passes.

For invariants, generate sequences with a fixed seed. Check each step,
including refusals, against an independent model. Keep each shrunk failure
as a regression case. For growing lists, compare names with the authoritative
list so substitutions cannot hide behind an unchanged count. Plant a fault
and watch the new test fail for that reason before restoring the fix.

### Diagnose a slow warm check

Enter the development shell once. Run `bloomery check` on unchanged sources twice and time the second command separately from shell startup. Compare runs with the same selectors and machine load. Check the built count first. With zero builds, static policies, source discovery and store lookups still take time.

Use `bloomery check timings --run RUN` with the printed run ID. Store hits have no fresh build durations. The wait rows (also `wait_ms` in JSON) separate two kinds of work.

- `lease:catalog`, `lease:planner` and other `lease:` entries measure waits for the optional admission daemon. Use `bloomery daemon status` during a slow run to inspect the queue and pressure.
- `lookup` measures store validity and output cutoff lookups. These can run concurrently. Wait totals can exceed elapsed time.

With `cache.push` configured, a pass or failure can start a background worker even when nothing built. The check returns without waiting for discovery or upload. Read the private `logs/cache-push.log` named on stderr for the result. Delivery is best effort and can be interrupted by CI teardown. Set `BLOOMERY_PUSH=0` to skip uploads. `bloomery check --no-write` alone still permits them.

### Reuse expensive runtime checks

A VM test that exercises a packaged server can opt in on the check derivation.

```nix
passthru.bloomeryCutoff.inputs = [ server ];
```

Choose a few packages whose contents determine the result. Avoid this option if the test relies on their store addresses or on state outside the derivation. An already valid check output counts as an ordinary store hit. When the check would otherwise build, Bloomery realizes the packages first and compares their output NAR hashes. An upstream comment can leave a previous pass reusable even through a wrapper. Changed package bytes, test scripts or other inputs invalidate reuse.

Bloomery keeps the 4096 most recently used passing keys per workspace in
the user cache under `bloomery/check/<workspace key>/cutoff-v1`. You can
delete this file safely. Keys separate systems and check IDs. If any derivation
declares `__impure` or disables sandboxing with `__noChroot`, Bloomery
warns and runs the check normally.

A hit counts as passed and appears as `cached by output` (`cached_by_output`
in JSON). A lookup error produces a warning and runs the check normally.
Use `bloomery check --no-cutoff` to bypass Bloomery's cache for one run.
Normal Nix store reuse still applies.

### Ignored tests run by another check

A full `bloomery check` does not count a requirement whose only references are
on `#[ignore]`d tests. When one of your checks runs those tests, for example
with a database beside them, declare the crate on that check:

```nix
passthru.bloomeryRunsIgnored = [ "my_crate" ];
```

Bloomery trusts this declaration, which covers the whole crate. Make sure that
the check runs all ignored tests of the crate and fails when one does not run.

### Adopting the template policies

Run `bloomery sync` if external target metadata is missing. Resolve failed
build scripts from their stderr. For suites with shared state, set
`workers = 1;` inside `playwrightTest` or `test.parallelIntegrationTests = false;`
in a Rust member override. The defaults allow parallel files and binaries.

Preview recommendations with `bloomery config upgrade --dry-run`. Templates
enable `checks.slowTests`, `checks.testDuration` and `checks.evalCost`.
Before adding tests, collect both baselines on each target system.

```bash bloomery-cli
bloomery check --init-durations
bloomery check --init-eval-costs
```

The first rebuilds cached checks including Playwright. The second refreshes
project evaluation costs. Commit `.bloomery/test-duration-summary.toml` and
`.bloomery/eval-cost-summary.toml`. Only initialization adds missing allowances.
Review increases and removals explicitly.

### Release notes for evaluation budgets

Downstream workspaces with evaluation budgets enabled inherit the new defaults
automatically. Local checks enforce completed measurements, including cached samples.
They stop unfinished profiling at completion and only note missing measurements. Each completed sample carries over to the next run.
Any nonempty `CI` value except `0` or `false` (case-insensitive) enables enforcement.
CI systems that leave `CI` unset must pass `bloomery check --eval-costs=enforce`.
Use `--eval-costs=report` for background warnings or `--eval-costs=off` to skip profiling.
With multiple jobs, neither local defaults nor report mode wait for unfinished measurements.
With `--jobs 1`, either mode waits for at most one missing projection after a successful
build. Later runs resume from completed samples.

The new cache key requires a one-time remeasurement. On first use Bloomery
deletes the old workspace cache (`runs/evaluation-cache.json`) and preserves
reviewed allowances. Samples expire after 30 days without use.
Explicit modes override CI. Initialization always waits for fresh measurements.

### Release notes for duration budgets

Run `bloomery config upgrade` and review the decision file diff. Config
format 3 adds optional `checks.testDuration.wallMultiplier` (3) and
`checks.testDuration.maxReplays` (3). Rust binaries use user plus system CPU
with a base of four times binaryMs. Wall ceilings multiply the accepted
value or, for unlisted subjects, the base plus margin. Only successful Rust binaries with
wall excesses alone qualify for serial confirmation. Cached outputs can hide
an earlier excess. Build checkMs now warns. Static exception counts include
recorded test keys, attributes, tags and tests covered by file exceptions.
Existing health floors change only with `bloomery check health update`.

### Reading check results

```bash bloomery-cli
bloomery check timings --limit 10
bloomery check timings --tests
bloomery check timings --binaries
bloomery check failures
bloomery check details f1
```

Add `--run RUN` to inspect a retained run. The default ranking shows builds
and evaluation costs. The other views show Rust and Playwright cases, or
Rust binaries and browser suites. Cache hits have no fresh execution times.
Use the reported failure ID in place of `f1`.

Inspect the slowest derivation, then its programs and individual cases.
Remove waits first. Carry large fixtures forward between steps, then split
independent cases into tests that can run concurrently.

For evaluation findings, isolate modules with
`lib.evalModules`, reuse evaluations and move assertions into the builder.
See `bloomery skill export` for the Nix checks guide.

`static:slow-tests` flags literal Rust sleeps and Playwright timers starting
at 1000 ms by default. Replace waits with a controlled clock or condition.
For a test of real timing, use
`#[cfg_attr(any(), bloomery(slow = "Measures timer drift"))]` or
`tag: ['@bloomery:slow Measures timer drift']`. Exact file paths under
`[checks.slowTests.exceptions]` need nonblank reasons. Aggregate duration
budgets still apply.

### Reproducing intermittent Rust test failures

Run `bloomery check flakes --repeat 8 --check '*:my-crate:test'` to build
eight variants together. Nix schedules them within its job limits. Each seed
chooses a shuffle order and a libtest thread count (1, 2, 4 or 8). Copy the
printed replay command to run a failed seed against the same source. Thread
scheduling can still vary. For example, to replay seed 3 use
`bloomery check flakes --repeat 1 --check '*:my-crate:test' --seed 3`.
Use `bloomery check flakes` to review local evidence. Identical derivations
with conflicting outcomes across runs produce advisory notices.

For CI, try `soak = 2` under `[checks]` in `.bloomery/config.toml`, or 5 for
a longer run. Each newly built Rust test binary runs normally and then repeats
in full with seeds starting at 1. A failure stops that binary and reports the
seed. Cached builds skip the work. The default is 0 extra passes.

## Builds during check planning

By default, `bloomery check` rejects import from derivation even for existing
workspaces. Reading a generated file with `builtins.readFile` or `import`
can force Nix to compile dependencies before planning finishes. Use the
reported check name and derivation to move the read into the check builder.

If the generated data must determine the derivation, document the reason
under `[checks.allowIFD]`, for example
`"docs:schema" = "Select validators from the generated schema"`.
Use the exact attribute without the system prefix. The exception applies on
every system and permits builds during evaluation of that check. Other
checks are planned separately with evaluation builds disabled.

If computing the check names already reads a derivation, for example to
import patched nixpkgs, individual names are unavailable. Set
`allowWorkspaceIFD = "Import patched nixpkgs to enumerate checks"` under
`[checks]` in `.bloomery/config.toml`. This permits evaluation builds for
**every** check, including discovery, profiling, flake hunting and confirmation.
Use a nonblank reason. Both options require a Bloomery library that accepts
the new keys. Upgrade the flake input together with the CLI.
Bloomery reports the first violation Nix encounters. Another may appear
after you fix it. A flake that sets `nixConfig.allow-import-from-derivation`
to true must remove it or document a workspace exception, even if you
permanently trusted the setting. Bloomery reports the disabled guard on
each run with a workspace exception.

Strict reads use separate Nix cache entries for `bloomeryStrictCatalog`
and `bloomeryStrictPlan`. Keep import from derivation disabled when
evaluating those attributes directly. Deliberately warming either strict
attribute with permission can hide a violation on the same commit.
Use `bloomeryCatalog` and `bloomeryPlan` for permissive reads. Bloomery
reads older shared records without caching under the strict policy.
