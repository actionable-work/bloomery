# Count path conversions in a flat workspace independently of evaluator speed.
{pkgs}: let
  sample = pkgs.writeText "member-exclusions.nix" ''
    let
      lib = import ${pkgs.path}/lib;
      sources = import ${../../lib/workspace/sources.nix} { inherit lib; };
      index = sources.nestedMemberIndex;
      names = builtins.genList (i: "crate-" + toString i) 128;
      flat = index (lib.genAttrs names (name: {
        __toString = _: builtins.trace "member-path" ("/workspace/" + name);
      }));
      root = builtins.toFile "workspace" "";
      members = {
        a = root + "/pkg/sub/deep";
        b = root + "/pkg-more";
        c = root + "/pkg/sub";
        pkg = root + "/pkg";
        alias = root + "/pkg";
      };
      nested = index members;
    in
      assert nested.pkg == [members.a members.c];
      assert nested.alias == nested.pkg;
      assert nested.c == [members.a];
      assert nested.a == [] && nested.b == [];
      assert builtins.getContext (builtins.head nested.pkg) == builtins.getContext members.a;
      builtins.all (name: builtins.getAttr name flat == []) names
  '';
in
  pkgs.runCommand "member-exclusions" {
    nativeBuildInputs = [pkgs.nix];
    passthru.bloomery = ["NIX-SOURCES-IDENTITY-037" "NIX-SOURCES-IDENTITY-038"];
  } ''
    export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
      NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
    mkdir -p "$NIX_CONF_DIR"
    nix-store --init
    nix-instantiate --eval --strict ${sample} > result 2> trace || { tail -20 trace >&2; exit 1; }
    grep -qx true result
    # Index each member and look it up once.
    count=$(grep -c 'member-path' trace)
    echo "$count path conversions for 128 members"
    test "$count" -le 256
    touch "$out"
  ''
