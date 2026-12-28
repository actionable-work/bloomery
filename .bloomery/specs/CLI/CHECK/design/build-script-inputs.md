# Build script input hygiene

## Check integration

`static:build-script-inputs` inspects build-dependency edges for workspace
crates that declare a `build.rs` in `bloomery.lock`, without invoking `rustc` or
Nix builds. It is opt-in through `checks.buildScriptInputs.enable`, which
defaults to `false`. Its enablement is independent of specification management,
Rust scanning, Nix check generation, and selected systems.

## Policy evaluation

- `checks.buildScriptInputs.deny` lists crate names or globs forbidden anywhere
  in a build script's direct or transitive non-dev dependency closure.
- `checks.buildScriptInputs.allow.<crate>` optionally defines an explicit
  allowlist of direct build-dependencies for that workspace crate.

Every violation reports `BuildScriptInputViolation`.
