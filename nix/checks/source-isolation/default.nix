{
  pkgs,
  cli,
  treefmtNix,
}: let
  # The driver imports lib/ from its own tree. Use the same build-tool
  # workspace as the quick benchmark so every declared member is present.
  inherit (pkgs.lib) fileset;
  source = fileset.toSource {
    root = ../../..;
    fileset = fileset.unions [
      ../source-isolation.py
      ../../../tests/source-isolation-workspace/fixtures/base
      (fileset.fileFilter (file:
          !(pkgs.lib.hasSuffix ".test.nix" file.name)
          && !(builtins.elem file.name ["tests.nix" "test-package.nix" "test-lock.nix"]))
        ../../../lib)
      ../../../packages/rust/bins/build-script
      ../../../packages/rust/bins/dependency-policy
      ../../../packages/rust/bins/test-runner
      ../../../packages/rust/bins/topcoat-bundler
      ../../../packages/rust/bins/unused-analyzer
      ../../../packages/rust/libs/shared/semver
    ];
  };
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
  check = suite: {
    passthru,
    needsCli ? true,
  }: let
    program = pkgs.lib.optionalString needsCli cli;
    guide = pkgs.lib.optionalString (suite == "test_only_fileset") "${../../../packages/rust/libs/docs/content/src/docs/overrides.md}";
  in
    pkgs.runCommand "isolation-${suite}" {
      passthru.bloomery =
        passthru.bloomery
        ++ pkgs.lib.optionals (!needsCli) ["NIX-SOURCES-FILESETS-028" "NIX-SOURCES-FILESETS-029"];
      nativeBuildInputs = [pkgs.nix pkgs.python3 pkgs.cargo pkgs.rustc];
    } ''
      export HOME="$TMPDIR" CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$TMPDIR/target"
      export NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
        NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
      mkdir -p "$NIX_CONF_DIR"
      echo "fsync-metadata = false" > "$NIX_CONF_DIR/nix.conf"
      nix-store --init
      cp -r ${source} "$TMPDIR/source"
      chmod u+w "$TMPDIR/source"
      cp ${../../../benchmarks/quick/tools}/* "$TMPDIR/source/"
      python3 "$TMPDIR/source/nix/checks/source-isolation.py" ${graph} "${program}" ${suite} ${guide}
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
