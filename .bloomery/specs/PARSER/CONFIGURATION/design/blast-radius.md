# Blast-radius configuration

`checks.blastRadius` configures `static:blast-radius` inside `[checks]`:

- `enable`: boolean, effective default `false`, recommended `true`.
- `baseline`: repository-relative TOML snapshot path, default
  `".bloomery/blast-radius-summary.toml"`.
- `crates`: list of exact workspace crate names or globs to track. An empty
  list tracks every workspace crate in `bloomery.lock`. Entries must be
  non-empty and unique.
- `includeDevDependencies`: boolean, default `false`.
- `maxRegression`: unsigned 32-bit integer, default `0`.
