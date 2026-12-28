# Reverse-dependency blast-radius ratchet

## Check integration

`static:blast-radius` computes transitive reverse-dependency counts for
workspace crates from `bloomery.lock` without invoking `rustc` or Nix builds.
It is opt-in through `checks.blastRadius.enable`, which defaults to `false`. Its
enablement is independent of specification management, Rust scanning, Nix check
generation, and selected systems.

## Baseline policy

The committed baseline defaults to `.bloomery/blast-radius-summary.toml` with
`schema_version = 1`, one `[crates."<name>"]` table containing `rdeps = <count>`
per tracked crate, and a trailing `# end` separator. When
`checks.blastRadius.crates` is empty, every workspace crate in `bloomery.lock`
is tracked. When non-empty, exact names and globs select the tracked subset.

Dev-dependencies are excluded unless `checks.blastRadius.includeDevDependencies`
is `true`. Workspace crate keys are matched longest-prefix-first against
`manifest-hashes` so sibling names such as `check` and `check-command` remain
distinct.

## Diagnostics

- Missing baseline reports `BlastRadiusBaselineMissing` with the encoded
  current snapshot.
- Tracked crates absent from the baseline report `BlastRadiusUnbaselined`.
- Entries in the baseline for unknown workspace crates or crates outside a
  configured subset report `BlastRadiusStaleEntry`.
- Any crate whose transitive reverse-dependency count exceeds
  `baseline + maxRegression` reports `BlastRadiusRegression` with an example
  shortest forward dependency path.
