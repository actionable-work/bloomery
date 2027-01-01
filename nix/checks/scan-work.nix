# Counts the evaluation work of the shared documentation, macro and clippy scans
# on a chain of 120 crates, where every crate depends on the one before it. Each crate must be judged once, not once per dependent: judging a crate
# for every dependent made the work grow with the square of the chain (measured
# on this chain: 791,000 primitive calls and 881,000 function calls, against
# 251,000 and 343,000 when each crate is judged once). Function and primitive
# calls are counted, never time.
{pkgs}: let
  inherit (pkgs) lib;
  source = lib.fileset.toSource {
    root = ../..;
    fileset = lib.fileset.unions [
      (import ./evaluator-inputs.nix {inherit lib;})
      ../../tests/crates-index
    ];
  };
  crates = 120;
  maxPrimOps = 400000;
  maxFunctionCalls = 600000;
in
  pkgs.runCommand "workspace-scan-work" {
    nativeBuildInputs = [pkgs.nix];
    passthru.bloomery = ["NIXLIB-FLAKE-OUTPUTS-049" "NIXLIB-FLAKE-OUTPUTS-055"];
  } ''
    export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc" NIX_STORE_DIR="$TMPDIR/store" \
      NIX_STATE_DIR="$TMPDIR/var/nix" NIX_LOCALSTATE_DIR="$TMPDIR/var" NIX_LOG_DIR="$TMPDIR/var/log"
    mkdir -p "$NIX_CONF_DIR" "$TMPDIR/ws/crates"
    echo "fsync-metadata = false" > "$NIX_CONF_DIR/nix.conf"
    nix-store --init

    ws="$TMPDIR/ws"
    printf '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n' > "$ws/Cargo.toml"
    printf 'version = 4\n' > "$ws/Cargo.lock"
    for i in $(seq 0 ${toString (crates - 1)}); do
      name=$(printf 'c%03d' "$i")
      mkdir -p "$ws/crates/$name/src"
      printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' "$name" > "$ws/crates/$name/Cargo.toml"
      printf '\n[[package]]\nname = "%s"\nversion = "0.1.0"\n' "$name" >> "$ws/Cargo.lock"
      if [ "$i" -gt 0 ]; then
        printf '\n[dependencies]\n' >> "$ws/crates/$name/Cargo.toml"
        dep=$(printf 'c%03d' $((i - 1)))
        printf '%s = { path = "../%s" }\n' "$dep" "$dep" >> "$ws/crates/$name/Cargo.toml"
        printf 'dependencies = ["%s"]\n' "$dep" >> "$ws/Cargo.lock"
      fi
      printf 'Prose only.\n' > "$ws/crates/$name/notes.md"
      printf '#![doc = include_str!("../notes.md")]\n#[path = "child.rs"] mod child;\n\npub fn value() -> u32 {\n    %s\n}\n' "$i" > "$ws/crates/$name/src/lib.rs"
      for n in $(seq 1 12); do
        printf '/// Ordinary documentation.\n#[cfg_attr(all(), doc = r##"A "quote" in prose."##)]\npub fn f%s() {}\n' "$n"
      done > "$ws/crates/$name/src/child.rs"
    done

    mkdir -p "$ws/crates/c001/tests" "$ws/crates/c001/examples"
    touch "$ws/crates/c001/tests/extra.rs" "$ws/crates/c001/examples/example.rs"

    NIX_SHOW_STATS=1 NIX_SHOW_STATS_PATH="$TMPDIR/stats.json" nix-instantiate --read-write-mode --eval --strict --expr '
      let
        pkgs = import ${pkgs.path} {system = "${pkgs.stdenv.hostPlatform.system}";};
        workspace = (import ${source}/lib/mk-workspace.nix {inherit pkgs;}) {
          root = /. + "'"$ws"'";
          checks = {enable = true; crateCheck = true; includePackageChecks = false;};
          source.cargoLock = /. + "'"$ws"'/Cargo.lock";
          source.bloomeryLock = null;
          features.cratesIoIndex = ${source}/tests/crates-index;
          devShell.enable = false;
        };
        # Compare each shared selection with an independent resolution.
        sources = import ${source}/lib/workspace/sources.nix {inherit pkgs; inherit (pkgs) lib;};
        sameInputs = member: let
          args = {crateDir = /. + ("'"$ws"'/crates/" + member); override = {};};
          shared = sources.memberSources args null;
        in shared.production.src == (sources.resolve args).src
          && shared.test.src == (sources.resolve (args // {includeTests = true;})).src
          && shared.all.src == (sources.resolve (args // {includeAllTargets = true;})).src;
        names = builtins.attrNames workspace.checks;
        count = suffix: builtins.length (builtins.filter (name: pkgs.lib.hasSuffix suffix name) names);
      in assert builtins.all sameInputs ["c000" "c001"]; {
        doctests = count ":doctest";
        typeChecks = count ":check";
        clippy = count ":clippy";
      }' | tee "$TMPDIR/counts.txt"

    stat() { grep -o "\"$1\": [0-9]*" "$TMPDIR/stats.json" | grep -o '[0-9]*$'; }
    primops=$(stat nrPrimOpCalls); calls=$(stat nrFunctionCalls)
    echo "chain of ${toString crates} crates: $primops primitive calls (limit ${toString maxPrimOps}), $calls function calls (limit ${toString maxFunctionCalls})"
    # Every crate is covered by clippy and has no example: no derivation of either kind.
    grep -qF '{ clippy = ${toString crates}; doctests = 0; typeChecks = 0; }' "$TMPDIR/counts.txt"
    [ "$primops" -le ${toString maxPrimOps} ]
    [ "$calls" -le ${toString maxFunctionCalls} ]
    touch "$out"
  ''
