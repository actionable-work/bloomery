## Measuring a change

From the Bloomery repository run `nix run .#bench-quick -- HEAD`. Substitute
a compatible Git revision for HEAD. The runner warms both versions and
alternates builds of the simple fixture for no change, app edits and library
edits. Compare median changes with the median absolute deviation. Repeat
small differences on a quiet machine.

On x86_64-linux, `benchmarks:quick` gates thunk and derivation counts for
simple and standard plus new package derivations after simple fixture edits.
Timing is advisory. Inspect `benchmarks/quick/budgets.tsv` before updating
a measured baseline. The separate `checks.evalCost` policy profiles the
selected workspace plan and individual project checks. Use `bloomery check --eval-costs=enforce`
to wait for a complete profile locally.

---

## Architectural Comparison Matrix

| Capability | Bloomery | Crane | Cargo2nix |
|---|---|---|---|
| **Compilation Unit** | Fine-grained per-crate rlib | Vendor archive / 2-stage cargo | Per-crate derivation |
| **Cargo Lock Sync** | Zero-IFD `bloomery.lock` | Standard Cargo lock | Manual JSON generation |
| **Asset Pipeline** | Automatic transitive `$out/bin/assets` | Manual derivation hooks | Manual derivation hooks |
| **Colocated Overrides** | `overrides.nix` next to `Cargo.toml` | Top-level overlay set | Top-level expr file |
| **Parallel Checks** | Independent clippy, test, doc | Sequential cargo commands | Custom nix expressions |
