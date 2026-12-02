# Structural benchmark checks, one evidence file per requirement story.
{
  lib,
  pkgs,
  nixpkgs,
  bloomery,
  system,
  root,
}: let
  context = import ./context.nix {inherit lib pkgs nixpkgs bloomery system root;};
  # Every sibling file except this one and the shared context is one story.
  stories =
    map (file: lib.removeSuffix ".nix" file)
    (builtins.filter (file: lib.hasSuffix ".nix" file && file != "default.nix" && file != "context.nix")
      (builtins.attrNames (builtins.readDir ./.)));
in
  lib.genAttrs' stories (story: lib.nameValuePair "benchmarks:${story}" (import ./${story}.nix {inherit context;}))
