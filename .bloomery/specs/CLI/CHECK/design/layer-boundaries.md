# Layer boundaries

## Check integration

`static:layer-boundaries` enforces directional dependency deny rules against
`bloomery.lock` without invoking `rustc` or Nix builds. It is opt-in through
`checks.layers.enable`, which defaults to `false`. Its enablement is
independent of specification management, Rust scanning, Nix check generation,
and selected systems.

## Rule evaluation

Each `[[checks.layers.deny]]` entry specifies non-empty `from` and `to` crate
name or glob lists. Optional `kinds` defaults to `["normal", "build"]`
(excluding `dev`). Optional `transitive` defaults to `true`. Optional
`message` attaches actionable guidance to violations.

Every matching forbidden dependency reports `LayerBoundaryViolation` with the
exact dependency path.
