# Serialize synthetic test overrides without running a formatter or importing a
# derivation. Positive records are based on normally generated fixture metadata.
{lib}: data: builtins.toFile "test-bloomery.lock" (import ./toml.nix {inherit lib;} data)
