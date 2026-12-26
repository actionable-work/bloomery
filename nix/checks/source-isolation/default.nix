{
  pkgs,
  source,
  cli,
  treefmtNix,
}: let
  graph = pkgs.writeText "isolation-graph.nix" ''
    {source, fixture}: let
      pkgs = import ${pkgs.path} {system = "${pkgs.stdenv.hostPlatform.system}";};
      make = overrides: (import (source + "/lib/mk-workspace.nix") {inherit pkgs;}) {
        root = fixture;
        inherit overrides;
        checks.enable = true;
      };
      ws = make {};
      lock = ws.checks."workspace:lock";
    in (import ${../../../benchmarks/quick/graph.nix} {
      inherit source fixture;
      nixpkgs = ${pkgs.path};
      treefmt = ${treefmtNix};
      system = "${pkgs.stdenv.hostPlatform.system}";
    }) // {
      selection = let
        crateDir = fixture + "/crates/app";
        other = make {
          app.testOnlyFileset = crateDir + "/src/second.rs";
          dep.env.SOME_KEY = "separate";
        };
      in {
        app = toString other.crates."app-0.1.0".src;
        dep = toString other.crates."dep-0.1.0".src;
        tests = toString other.checks."app:test".src;
      };
      acceptsPinned = let
        crateDir = fixture + "/crates/app";
        sources = import (source + "/lib/workspace/sources.nix") {inherit pkgs; inherit (pkgs) lib;};
        pinned = sources.resolve {
          inherit crateDir;
          pinned = true;
          override.testOnlyFileset = crateDir + "/src/tests.rs";
        };
      in (builtins.tryEval pinned.production).success;
      recovery = {
        shell = ws.devShell.drvPath;
        command = lock.buildCommand;
        errors = lock.bloomeryLockErrors;
        crate = ws.crates."app-0.1.0".drvPath;
        guarded = toString ws.crates."app-0.1.0".src == toString lock;
      };
    }
  '';
  check = suite: {passthru}:
    pkgs.runCommand "isolation-${suite}" {
      inherit passthru;
      nativeBuildInputs = [pkgs.nix pkgs.python3 pkgs.cargo pkgs.rustc];
    } ''
      export HOME="$TMPDIR" CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$TMPDIR/target"
      export NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
        NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
      mkdir -p "$NIX_CONF_DIR"
      echo "fsync-metadata = false" > "$NIX_CONF_DIR/nix.conf"
      nix-store --init
      python3 ${source}/nix/checks/source-isolation.py ${graph} ${cli} ${suite}
      touch "$out"
    '';
in
  (import ./inputs.nix {inherit check;})
  // (import ./freshness.nix {inherit check;})
  // (import ./policy.nix {inherit check;})
  // (import ./members.nix {inherit check;})
  // (import ./targets.nix {inherit check;})
  // (import ./test-only.nix {inherit check;})
  // (import ./manifests.nix {inherit check;})
