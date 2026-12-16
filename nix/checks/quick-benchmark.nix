{
  system,
  root ? ../..,
  fetchTree ? builtins.fetchTree,
}: let
  # This snapshot owns both the evaluator and the evaluated package set.
  # Update them together with reviewed evaluator budgets.
  snapshot = fetchTree {
    type = "github";
    owner = "NixOS";
    repo = "nixpkgs";
    rev = "39b5f66b5e5b20ccd09f8bb68dfb44126068fe94";
    narHash = "sha256-vrZ57D6py3H5lm1PIVOoIsn2MKetRMkXCz/YKuyb19A=";
  };
  treefmtNix = fetchTree {
    type = "github";
    owner = "numtide";
    repo = "treefmt-nix";
    rev = "a6b1779a5e91ce6f4533c1dba3317c5f2d71510a";
    narHash = "sha256-2Q/NnIZQfZPvRPTXRUA0+3CCPJ8MvgqtYmSM3Q+wz0s=";
  };
  pkgs = import snapshot {inherit system;};
  inherit (pkgs) lib;
  nix = assert pkgs.nix.version == "2.35.6"; pkgs.nix;
  catalog = lib.importJSON (root + "/benchmarks/harness/scenarios.json");
  scenarios = pkgs.writeText "scenarios" (lib.concatMapStrings (s: "${s.id} ${s.mutation} ${
      if s.target == null
      then "-"
      else s.target
    }\n")
    catalog.scenarios);
  quickSets = builtins.mapAttrs (_: f: {inherit (f) bloomery-quick;}) (lib.importJSON (root + "/benchmarks/harness/derivations.json"));
  expectations = pkgs.writeText "quick-sets.json" (builtins.toJSON (builtins.mapAttrs (_: f: f.bloomery-quick) quickSets));
  source = builtins.path {
    name = "quick-source";
    path = root;
    filter = path: _: let
      rel = lib.removePrefix (toString root + "/") path;
    in
      builtins.elem rel ["benchmarks" "lib" "benchmarks/fixtures" "benchmarks/quick"]
      || (lib.hasPrefix "lib/" rel
        && !(lib.hasSuffix ".test.nix" rel)
        && !(builtins.elem rel ["lib/tests.nix" "lib/test-package.nix" "lib/test-lock.nix" "lib/check-catalog-budget.json"]))
      || lib.hasPrefix "benchmarks/quick/" rel
      || (lib.hasPrefix "benchmarks/fixtures/" rel && !(lib.hasSuffix ".gen" rel))
      || builtins.elem rel ["packages" "packages/rust" "packages/rust/bins" "packages/rust/libs" "packages/rust/libs/shared"]
      || builtins.match "packages/rust/(bins/(build-script|dependency-policy|test-runner|topcoat-bundler|unused-analyzer)|libs/shared/semver)(/(Cargo.toml|src(/.*)?|seeded(/.*)?))?" rel != null;
  };
  graph = pkgs.writeText "quick-graph.nix" ''
    {source, fixture}: import ${root + "/benchmarks/quick/graph.nix"} {
      inherit source fixture;
      nixpkgs = ${snapshot};
      treefmt = ${treefmtNix};
      system = "${system}";
    }
  '';
  tool = import ./quick/timings.nix {inherit pkgs root;};
  setup = ''
    # Keep store, source and temporary fixture path lengths stable for gc.totalBytes.
    pad=$((64 - ''${#TMPDIR}))
    test "$pad" -gt 0
    export TMPDIR="$TMPDIR/$(printf '%0*d' "$pad" 0)"
    mkdir -p "$TMPDIR"
    export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
      NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
    mkdir -p "$NIX_CONF_DIR"
    printf 'fsync-metadata = false\nallow-import-from-derivation = false\nexperimental-features = nix-command flakes\n' > "$NIX_CONF_DIR/nix.conf"
    nix-store --init
    cd ${source}
  '';
  observe = fixture:
    pkgs.runCommand "quick-observe-${fixture}" {
      nativeBuildInputs = [nix pkgs.patch pkgs.python3];
    } ''
      ${setup}
      cp -r . "$TMPDIR/source"
      cd "$TMPDIR/source"
      chmod u+w .
      cp benchmarks/quick/tools/* .
      python3 -B benchmarks/quick/gate.py ${graph} ${scenarios} ${fixture} > "$out"
    '';
  observations = map observe ["simple" "standard" "standard-members" "large"];
  matrix =
    pkgs.runCommand "quick-matrix" {
      nativeBuildInputs = [pkgs.python3];
      passthru.bloomery = [
        "REPOSITORY-BENCHMARKS-QUICK-001"
        "REPOSITORY-BENCHMARKS-QUICK-002"
        "REPOSITORY-BENCHMARKS-QUICK-007"
        "REPOSITORY-BENCHMARKS-QUICK-008"
        "REPOSITORY-BENCHMARKS-QUICK-009"
      ];
    } ''
      cd ${source}
      NIX_STORE_DIR="$TMPDIR/store" python3 -B benchmarks/quick/gate.py compare ${expectations} ${lib.concatStringsSep " " observations} > "$out"
    '';
in {
  app = pkgs.writeShellApplication {
    name = "bench-quick";
    runtimeInputs = [pkgs.git pkgs.gnutar nix pkgs.coreutils];
    text = ''
      tmp=$(mktemp -d)
      trap 'rm -rf "$tmp"' EXIT
      TMPDIR="$tmp" ${tool} ${graph} ${scenarios} timed "$@"
    '';
  };
  inherit matrix;
  check = let
    component = suite: {passthru}:
      pkgs.runCommand "quick-${suite}" {
        inherit passthru;
        nativeBuildInputs = [nix pkgs.python3];
        scenarios = pkgs.writeText "quick-rows.json" (builtins.toJSON {
          scenarios = map (s: {inherit (s) id mutation target;}) catalog.scenarios;
        });
        derivations = pkgs.writeText "quick-expectations.json" (builtins.toJSON quickSets);
        recipe = pkgs.writeText "quick-identity.nix" ''
          {root}: (import ${./quick-benchmark.nix} {
            inherit root;
            system = "${system}";
            # Resolve only the two explicit pins offline. Exercise the same
            # input selection as the public check even with no root lock.
            fetchTree = pin: {
              nixpkgs = "${snapshot}";
              treefmt-nix = "${treefmtNix}";
            }.''${pin.repo};
          }).matrix.drvPath
        '';
      } ''
        ${setup}
        python3 -B benchmarks/quick/components.py ${suite}
        touch "$out"
      '';
    components = [
      (import ./quick/fixtures.nix {inherit component;})
      (import ./quick/large.nix {inherit component;})
      (import ./quick/decisions.nix {inherit component;})
      (import ./quick/identities.nix {inherit component;})
      (import ./quick/isolation.nix {inherit component;})
    ];
  in
    import ./quick/edits.nix {inherit pkgs lib tool matrix components;};
}
