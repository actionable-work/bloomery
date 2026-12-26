# Count validation projections independently of evaluator speed. Decoding
# gets the regular library, so this counts only the validator's projections.
{pkgs}: let
  sample = pkgs.writeText "shared-contexts.nix" ''
    let
      lib = import ${pkgs.path}/lib;
      reader = import ${../../../lib/workspace/lock-format.nix} { inherit lib; };
      bindings = import ${../../../lib/workspace/dependency-bindings.nix} {
        lib = lib // { unique = xs: builtins.trace "edge-projection" (lib.unique xs); };
      };
      lock = reader.decode {
        version = 7;
        packages.app = {
          dependency-edges = ["dep"];
          variants = [{dependency-edges = [{package = "dep"; kind = "build";}];}];
        };
        packages.dep.lib-name = "dep";
        contexts = lib.genAttrs (builtins.genList (i: "member-''${toString i}") 64)
          (_: { packages = ["app" "dep"]; }) // {
            other = { packages = ["app" "dep"]; variants.app = 0; };
          };
      };
    in builtins.seq (bindings.validate lock) true
  '';
in
  pkgs.runCommand "shared-context-validation" {
    nativeBuildInputs = [pkgs.nix];
    passthru.bloomery = ["NIXLIB-GRAPH-RESOLUTION-037"];
  } ''
    export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
      NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
    mkdir -p "$NIX_CONF_DIR"
    nix-store --init
    nix-instantiate --eval --strict ${sample} > result 2> trace || { cat trace >&2; exit 1; }
    grep -qx true result
    # Two global records and one distinct variant.
    test "$(grep -c 'edge-projection' trace)" -eq 3 || { cat trace >&2; exit 1; }
    touch "$out"
  ''
