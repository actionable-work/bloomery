## Measuring a change

From the Bloomery repository run `nix run .#bench-quick -- HEAD`. Substitute
a compatible Git revision for HEAD. The runner warms both versions and
alternates builds of the simple fixture for no change, app edits and library
edits. Compare median changes with the median absolute deviation. Repeat
small differences on a quiet machine.

On x86_64-linux, `benchmarks:quick` gates thunks, allocated bytes and
fixture-owned package and check derivations for simple, standard, separate
member contexts and a generated large workspace. Inspect
`benchmarks/quick/budgets.json` and the rebuild sets before updating a
baseline. Timing is advisory. The separate `checks.evalCost` policy profiles the
selected workspace plan and individual project checks. Use `bloomery check --eval-costs=enforce`
to wait for a complete profile locally.

---

## Weekly comparisons

Run `nix run .#bench` to measure both fixtures or add
`-- --fixture simple --builder dream2nix` to select one builder.
The weekly archive lives on the `bench-results` branch. Compare runs
within the series starting 2026-12-15 with matching runner settings.

All builders produce the app binary. Check workloads vary.

| Builder | Check workload |
| --- | --- |
| Bloomery | Per-crate checks, tests, doctests, Clippy and docs |
| crane | Workspace tests, Clippy and docs |
| crate2nix | App build only |
| dream2nix | Workspace tests |
| naersk | Workspace tests |
| nix-cargo-integration | Per-crate tests |
| rustPlatform | Workspace tests |
