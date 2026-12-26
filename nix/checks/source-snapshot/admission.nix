{
  pkgs,
  cli,
}: let
  scenario = import ./scenario.nix {inherit pkgs cli;};
in
  (scenario "admission" ''
    export BLOOMERY_DAEMON_SOCKET="$root/coord.sock"
    ${cli} daemon serve > "$root/daemon" 2>&1 &
    server=$!
    trap 'kill "$server" 2>/dev/null || true; wait "$server" || true' EXIT
    for attempt in $(seq 1 500); do
      [[ -S "$BLOOMERY_DAEMON_SOCKET" ]] && break
      sleep 0.01
    done
    [[ -S "$BLOOMERY_DAEMON_SOCKET" ]] || { cat "$root/daemon"; exit 1; }
    mkdir plain && cd plain
    fixture 'printf ok > \$out'

    # Each acquisition records a wait, even when admitted immediately.
    admitted() {
      local n
      for kind in catalog planner; do
        n=$(grep -l "lease:$kind" "$XDG_CACHE_HOME"/bloomery/check/*/runs/*/manifest.toml | wc -l)
        [[ $n == "$1" ]] || fail "expected $1 $kind admissions, got $n"
      done
    }
    passes 2 "cold evaluation"
    admitted 1
    : > "$root/calls"
    passes 0 "warm lookup"
    [[ $(grep -c '^flake metadata ' "$root/calls") == 1 ]] || fail "expected one locked fingerprint"
    [[ $(grep -c '^derivation show .*-bloomery-.*[.]drv ' "$root/calls") -ge 2 ]] || fail "expected both store records"
    if grep -q '#bloomeryStrict' "$root/calls"; then fail "unexpected record evaluation"; fi
    admitted 1
    echo more > data
    passes 2 "changed source"
    admitted 2
    passes 0 "second warm lookup"
    admitted 2

    find "$XDG_CACHE_HOME/bloomery" -name 'record-v1-*' -exec truncate -s 7 '{}' +
    passes 0 "damaged entries fall back to ordinary admission"
    admitted 3
    passes 0 "repaired entries"
    admitted 3
    export NIX_FIXTURE_VERSION="another version"
    passes 2 "separate evaluator settings"
    admitted 4
    passes 0 "warm in the new scope"
    admitted 4

    # Keep the Nix evaluation cache warm but take away the direct read
    # or the proof that it belongs to this snapshot.
    mkdir "$root/other"
    cat > "$root/other/nix" <<'WRAPPER'
    #!${pkgs.runtimeShell}
    if [[ $mode == unverified && "$1 $2" == "flake metadata" ]]; then
      echo '{}'
      exit 0
    fi
    if [[ $mode == missing && "$1 $2 $3" == "derivation show "*-bloomery-*.drv ]]; then
      exit 1
    fi
    exec "$HOME/bin/nix" "$@"
    WRAPPER
    chmod +x "$root/other/nix"
    export PATH="$root/other:$PATH"
    export mode=missing
    passes 0 "missing record derivations"
    admitted 5
    export mode=unverified
    passes 0 "no locked identity"
    admitted 6
    export mode=ordinary
    export NIX_CONFIG="$NIX_CONFIG
    eval-cache = false"
    passes 2 "disabled evaluation cache"
    admitted 7
  '').overrideAttrs {
    passthru.bloomery = ["CLI-DAEMON-CLIENT-024" "CLI-DAEMON-CLIENT-025" "CLI-DAEMON-CLIENT-026"];
  }
