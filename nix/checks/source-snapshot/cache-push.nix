{
  pkgs,
  cli,
}: let
  scenario = import ./scenario.nix {inherit pkgs cli;};
in
  (scenario "cache-push" ''
    mkdir plain && cd plain
    fixture 'printf ok > \$out'
    passes 2 "warm the check"

    # Hold recursive discovery until the foreground command and its output
    # pipe have closed. A synchronous check cannot reach the FIFO writer.
    mkfifo "$root/release"
    cat > "$root/bin/nix" <<'WRAPPER'
    #!${pkgs.runtimeShell}
    if [[ " $* " == *" --recursive "* ]]; then
      read -r line < "$HOME/release" || exit 1
    fi
    exec "$realNix" "$@"
    WRAPPER
    export BLOOMERY_PUSH="[\"tee\",\"$root/received\"]"
    set -o pipefail
    timeout 45 ${cli} check --no-write --check 'nix:*' --json 2>&1 | cat > "$root/report" || fail "check blocked"
    log=$(sed -n 's/^cache push started .*), log //p' "$root/report")
    [[ -f "$log" && ! -s "$log" && ! -e "$root/received" ]] || fail "expected a pending upload"
    echo ready | timeout 30 tee "$root/release" >/dev/null || fail "no discovery worker"
    timeout 30 bash -c 'until grep -q "cache push" "$1"; do sleep 0.05; done' _ "$log" || fail "no worker result"
    cat "$log"
    grep -q 'cache push succeeded' "$log"
    grep -q -- '-report$' "$root/received"
  '').overrideAttrs {
    passthru.bloomery = ["CLI-CHECK-PUSH-012"];
  }
