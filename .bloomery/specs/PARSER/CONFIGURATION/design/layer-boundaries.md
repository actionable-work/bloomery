# Layer-boundary configuration

`checks.layers` configures `static:layer-boundaries` inside `[checks]`:

- `enable`: boolean, effective default `false`, recommended `true`.
- `deny`: array of rule tables with non-empty `from` and `to` string lists,
  optional `kinds` (defaults to `["normal", "build"]`; valid values:
  `"normal"`, `"build"`, `"dev"`), optional `transitive` (defaults to `true`),
  and optional non-empty `message`.

Optional `except` is a non-empty list of nonblank source selectors.
Omission excludes nothing. Each entry of `from`, `to` and `except`
selects a crate name glob or a directory glob prefixed with `path:`.
