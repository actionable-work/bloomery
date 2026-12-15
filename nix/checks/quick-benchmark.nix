{
  pkgs,
  treefmtNix,
  source,
}: let
  inherit (pkgs.stdenv.hostPlatform) system;
  catalog = builtins.fromJSON (builtins.readFile ../../benchmarks/harness/scenarios.json);
  scenarios = pkgs.writeText "scenarios" (pkgs.lib.concatMapStrings (s: "${s.id} ${s.mutation} ${
      if s.target == null
      then "-"
      else s.target
    }\n")
    catalog.scenarios);
  graph = pkgs.writeText "quick-graph.nix" ''
    {source, fixture}: import ${../../benchmarks/quick/graph.nix} {
      inherit source fixture;
      nixpkgs = ${pkgs.path};
      treefmt = ${treefmtNix};
      system = "${system}";
    }
  '';
  tool = pkgs.runCommandCC "quick-bench" {nativeBuildInputs = [pkgs.rustc];} ''
    rustc --edition 2021 --test ${../../benchmarks/quick/main.rs} -o tests
    ./tests
    rustc --edition 2021 ${../../benchmarks/quick/main.rs} -o "$out"
  '';
in {
  app = pkgs.writeShellApplication {
    name = "bench-quick";
    runtimeInputs = [pkgs.git pkgs.gnutar pkgs.nix pkgs.coreutils];
    text = ''
      tmp=$(mktemp -d)
      trap 'rm -rf "$tmp"' EXIT
      TMPDIR="$tmp" ${tool} ${graph} ${scenarios} timed "$@"
    '';
  };
  check =
    pkgs.runCommand "quick-benchmark" {
      nativeBuildInputs = [pkgs.nix pkgs.jq pkgs.patch];
      passthru.bloomery = [
        "REPOSITORY-BENCHMARKS-QUICK-001"
        "REPOSITORY-BENCHMARKS-QUICK-002"
        "REPOSITORY-BENCHMARKS-QUICK-003"
        "REPOSITORY-BENCHMARKS-QUICK-004"
        "REPOSITORY-BENCHMARKS-QUICK-005"
      ];
    } ''
      export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
        NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
      mkdir -p "$NIX_CONF_DIR"
      echo "fsync-metadata = false" > "$NIX_CONF_DIR/nix.conf"
      nix-store --init
      cd ${source}
      ${tool} ${graph} ${scenarios} check > "$out"
    '';
}
