# Summary formats and JSON dependencies

Run `bloomery config upgrade` before using format 4. It validates all three
summaries, writes TOML at the configured paths and removes their legacy JSON
sources. Each key identifies one table. Inapplicable scores use `"unscored"`
and unrestricted selection uses `"all"`. Other scores are integer hundredths.

```toml
[crates."packages/x/"]
floor = 9750

[crates."packages/y/"]
floor = "unscored"

# end
```

The closing comment keeps a separator after the last value. A branch that
appends a table can merge with a branch editing that value. Git can still
conflict on simultaneous insertions at the same position. See the
[summary measurements](../benchmarks/README.md#reviewed-summary-io).

## Committed file sizes

**Full checks fail on oversized files or entries, including Cargo.lock and
flake.lock, and on unreachable flake nodes.** The growth report alone is
informational. Review the named contributors before changing dependencies.
Run `bloomery config upgrade` first. It leaves old, incomplete or unreadable
Bloomery locks intact for `bloomery sync` to regenerate. Custom baselines
without a `.json` suffix convert in place.

Bytes in Bloomery before and after upgrading and syncing. Summary names are
relative to `.bloomery/`. The original summaries used the same stems with
a JSON extension.

| File | Before | After | Reader and required data |
| --- | ---: | ---: | --- |
| `code-health-summary.toml` | 3,246 | 3,124 | Health comparison reads schema, algorithm, scoring and selection policy, workspace and crate floors in hundredths. A trailing slash stands for the directory's Cargo.toml. |
| `eval-cost-summary.toml` | 339 | 218 | Evaluation review reads the schema and explicit thunks and allocated byte limits by check. |
| `test-duration-summary.toml` | 213 | 195 | Duration review reads the schema and integer millisecond limits by check and timed subject. Derivation warnings use configuration. |
| `bloomery.lock` | 224,452 | 97,067 | Nix builders and sync read format, freshness hashes, targets, features, dependency bindings, member variants, license and publication metadata. |
| `Cargo.lock` | 80,022 | 80,151 | Cargo, sync and Nix read package identities, sources, checksums and dependency graph. |
| `flake.lock` | 1,651 | 1,651 | Nix resolves the root, input references, original sources and pinned revisions with hashes. |

Cargo and Nix own the last two formats. Bloomery preserves their encodings.
The docs checker reads the hand-maintained `.bloomery/docs.manifest.toml`
(1,493 bytes) for roots, paths and feature coverage. The check catalog is
evaluated in memory. Configuration, spec records, inline config documentation
and files scaffolded by init become user-edited sources. They are outside
the generated lock and summary budgets.

Full checks compare bytes against Git HEAD, falling back to the old JSON
paths. Let C count Nix checks, T timing rows, M selected crates, S explicitly
configured members, P Cargo packages, D direct dependency references across
packages and L local packages.

| File | Total bytes | Entry bytes |
| --- | --- | --- |
| Health | 1,024 + 256 M + 128 S | 512 per table plus 128 S for selection |
| Evaluation | 128 + 192 C | 512 per table |
| Duration | 128 + 512 (C + T) | 1,024 per table |
| Cargo | 4,096 + 320 P + 64 D plus source bytes beyond 64 per package and dependency reference bytes beyond 48 each | 8,192 + 1,024 per direct dependency |
| Bloomery | 1,024 + 192 P + 64 D + 384 L plus resolutions below | 1,024 + 512 per direct dependency plus resolutions, 256 + 128 P per context, 64 + 160 L for hashes |
| Flake | 512 + 640 per reachable node + 128 per input plus original and locked URL bytes beyond 64 each | 8,192 + 1,024 per input, measured as compact JSON with node name |

For Bloomery add 48 bytes per feature, 192 per distinct variant, 64 per variant
edge and 64 per index in each distinct variant selection map. Package tables allow 128 bytes
per feature, 256 per variant and 512 per variant edge, including variant features
in both feature counts.

* **Cargo.lock** — Restore unintended edits from Git. Review redundant versions
  with `cargo tree -d` and unusually long source URLs. Reconcile the manifest
  and run `bloomery sync` to regenerate the locks.
* **flake.lock** — Remove unused inputs from `flake.nix`, review duplicate pins
  and use `follows` for intentionally shared inputs. Run `nix flake lock` to
  prune unreachable nodes and reconcile missing references.
* **bloomery.lock** — Run `bloomery sync` for stale, oversized or legacy locks.
  Review unexpectedly broad feature selections if a regenerated file still fails.
* If a clean, necessary dependency graph exceeds a bound, report the file size,
  bound and largest contributors to Bloomery so the allowance can be reviewed.
  Keep generated metadata intact.

Refresh stale decisions with
`bloomery check health update`, `bloomery check --init-eval-costs` or
`bloomery check --init-durations`. Review the diff. Cached runs without
timing evidence cannot establish that a test disappeared.

## Storage changes

* Check manifests, reports, timings, evaluation samples, derivation logs and
  flake evidence use private TOML. Immutable runs and old cache entries remain
  readable through a JSON fallback. Mutable history migrates on the next write.
* The dependency policy builder emits one deadline and selector per line.
  Cached Nix outputs can still contain the former JSON map.
* Scripted invocation counts live in the Rust test. Plan evaluation limits
  live in the Nix check definition. Both keep the reviewed values.

## Remaining JSON boundaries

| Consumer | Why JSON remains |
| --- | --- |
| Config upgrade and retained artifact readers | Import legacy decisions and historical data. Only upgrade reads JSON summaries. |
| Check, build, disk, progress and Nix adapters | Nix evaluation, flake and derivation metadata, path info, store queries, internal log events and evaluator statistics use JSON. |
| Sync, Cargo metadata and registry lookup | Cargo metadata, sparse index records, crates.io API responses and flake locks have externally defined formats. |
| Rust runner, unused dependency analyzer and Playwright | Compiler diagnostics, harness events, test timing lines, reporter settings and results cross tool boundaries. Quoted subject names retain existing identities. |
| CLI output, config context and specification reports | Public machine-readable commands, diagnostics, paging, cfg inputs, report identities and canonical digests must remain interoperable. |
| Builders and Nix checks | Nix uses `builtins.toJSON` for structured arguments to builders, dependency policies, catalogs and plans. Build script metadata and crate archives have versioned consumers. Manifest and cache hashes preserve existing key bytes. |
| Benchmarks, workflows and fixtures | Hyperfine exports, published history, scenarios, derivation expectations, quick budgets, tool outputs and protocol fixtures preserve recorded schemas. |

Follow up separately on versioning the published benchmark files and
`nix-support/meta.json` and `nix-support/build-script.json` before changing
their encodings. Test fixtures that exercise these interfaces follow the same
formats. The CLI shares Serde values with its public output layer. A second
JSON parser for selected inputs would keep that dependency and add another
implementation of string escaping, number handling and diagnostics. Prefer
typed Serde decoding for fixed external schemas.
