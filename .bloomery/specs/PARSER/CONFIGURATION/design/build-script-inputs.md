# Build script input configuration

`checks.buildScriptInputs` configures `static:build-script-inputs` inside
`[checks]`:

- `enable`: boolean, effective default `false`, recommended `true`.
- `deny`: list of non-empty crate names or globs forbidden as direct or
  transitive build-script dependencies.
- `allow`: optional table mapping workspace crate names to allowlists of direct
  build-dependencies.
