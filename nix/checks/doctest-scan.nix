{pkgs}: let
  scan = pkgs.writeText "scan.nix" ''
    let
      lib = import ${pkgs.path}/lib;
      scanner = import ${../../lib/workspace/doctests.nix} {inherit lib;};
      sources = builtins.fromJSON (builtins.readFile (builtins.getEnv "cases"));
      judge = source:
        if builtins.isString source then scanner.mayHoldDoctest source
        else scanner.mayHaveDoctests {
          crateDir = builtins.getEnv "TMPDIR" + "/" + (source.root or source.folder);
          libPath = if source ? root then "src/mod.rs" else "./mod.rs";
        };
    in builtins.map judge sources
  '';
in
  pkgs.runCommand "doctest-scan" {
    nativeBuildInputs = [pkgs.nix pkgs.python3 pkgs.rustc pkgs.stdenv.cc];
    passthru.bloomery = [
      "NIXLIB-FLAKE-OUTPUTS-052"
      "NIXLIB-FLAKE-OUTPUTS-053"
    ];
  } ''
    export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
      NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
    mkdir -p "$NIX_CONF_DIR"
    nix-store --init
    export cases="$TMPDIR/cases.json"
    rustc --edition=2021 --crate-type proc-macro --crate-name examples ${./doctest-macros.rs} -o libexamples.so
    python3 ${./doctest-scan.py} ${scan}
    touch "$out"
  ''
