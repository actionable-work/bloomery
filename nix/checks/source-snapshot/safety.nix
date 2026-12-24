{
  pkgs,
  cli,
}: let
  scenario = import ./scenario.nix {inherit pkgs cli;};
in
  (scenario "safety" ''
    # A permissive result under the same installable never serves a strict read.
    mkdir "$root/strict" && cd "$root/strict"
    fixture 'printf ok > \$out'
    sed -i 's/report = mk "report" ".*";/report = mk "report" ("printf ok > \\$out # " + read "generated-source");/' flake.nix
    : > "$root/calls"
    check && fail "strict evaluation accepted a generated source"
    installable=$(grep -o 'path:[^ ]*#bloomeryStrictPlan.x86_64-linux' "$root/calls" | head -1)
    [[ -n $installable ]] || fail "no snapshot installable"
    "$realNix" derivation show --option allow-import-from-derivation true "$installable" >/dev/null
    for cache in "$XDG_CACHE_HOME"/bloomery/permissive/*; do
      XDG_CACHE_HOME=$cache "$realNix" derivation show --option allow-import-from-derivation true "$installable" >/dev/null
    done
    check && fail "a permissive result served a strict read"
    grep -q allow-import-from-derivation "$root/report" || fail "rejected for another reason"

    # Start the record scenarios from an empty cache and store.
    rm -rf "$XDG_CACHE_HOME"
    nix-store --gc >/dev/null 2>&1

    mkdir "$root/plain" && cd "$root/plain"
    fixture 'printf ok > \$out'
    passes 2 "first run"
    plan=$(find "$NIX_STORE_DIR" -maxdepth 1 -name '*-bloomery-plan.drv')
    [[ -f $plan ]] || fail "no plan record"

    # The latest record is a garbage collection root.
    nix-store --gc >/dev/null 2>&1
    [[ -f $plan ]] || fail "plan record was collected"
    passes 0 "after garbage collection"

    # A record that is collected anyway is recorded again.
    rm -r "$XDG_CACHE_HOME"/bloomery/snapshot/*/roots
    nix-store --gc >/dev/null 2>&1
    [[ ! -e $plan ]] || fail "unrooted plan record survived"
    check || fail "collected record"
    passes 0 "after recording again"

    # An entry whose derivation evaluation no longer yields, as after an
    # evaluator change, would fail on every later run.
    for name in catalog plan; do
      old=$(basename "$(find "$NIX_STORE_DIR" -maxdepth 1 -name "*-bloomery-$name.drv")")
      stale=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bloomery-$name.drv
      for db in "$XDG_CACHE_HOME"/bloomery/strict/*/nix/eval-cache-*/*.sqlite; do
        sqlite3 "$db" "update Attributes set value = replace(value, '$old', '$stale') where value like '%$old'"
      done
      grep -qa "$stale" "$XDG_CACHE_HOME"/bloomery/strict/*/nix/eval-cache-*/* || fail "no $name entry to spoil"
      check || fail "stale $name entry"
      passes 0 "after repairing the $name entry"
    done

    # A check that changes its source leaves no pass for the old content.
    mkdir "$root/edited" && cd "$root/edited"
    fixture "echo more >> $root/edited/data; printf ok > \\\$out"
    echo data > data
    check && fail "passed although the source changed"
    grep -q 'workspace changed during the check (data)' "$root/report" || fail "edit not reported"

    # A file rewritten in place while it is snapshotted, keeping its size and
    # modification time, within the second Git recorded.
    mkdir "$root/racy" && cd "$root/racy"
    fixture 'printf ok > \$out'
    export realGit=$(command -v git)
    cat > "$root/bin/git" <<'WRAPPER'
    #!${pkgs.runtimeShell}
    if [[ -e $HOME/rewrite && " $* " == *" update-index --add "* ]]; then
      rm "$HOME/rewrite"
      cat > "$HOME/paths"
      file=$HOME/racy/data
      while :; do
        printf aaaa > "$file" && touch -d 2000-01-01 "$file"
        second=$(stat -c %Z "$file")
        "$realGit" "$@" < "$HOME/paths"
        printf bbbb > "$file" && touch -d 2000-01-01 "$file"
        [[ $(stat -c %Z "$file") != "$second" ]] || exit 0
      done
    fi
    exec "$realGit" "$@"
    WRAPPER
    chmod +x "$root/bin/git"
    printf aaaa > data
    : > "$root/rewrite"
    check && fail "passed on content rewritten during the snapshot"
    grep -q 'workspace changed during the check (data)' "$root/report" || fail "rewrite not reported"
    [[ $(cat data) == bbbb ]] || fail "the file was not rewritten"
    rm "$root/bin/git"

    # Concurrent runs, in one workspace and in two, leave each other alone.
    mkdir "$root/shared" && cd "$root/shared"
    fixture 'printf ok > \$out'
    head -c 3000000 /dev/urandom > large
    mkdir many && for i in {1..3000}; do echo "$i" > "many/$i"; done
    cp -a . "$root/shared-copy"
    pids=()
    for dir in shared shared shared shared-copy shared-copy; do
      (cd "$root/$dir" && timeout 300 ${cli} check --no-write --check 'nix:*' --json > "$root/report.''${#pids[@]}" 2>&1) &
      pids+=($!)
    done
    for i in "''${!pids[@]}"; do
      wait "''${pids[$i]}" || { cp "$root/report.$i" "$root/report"; fail "concurrent run $i"; }
      ! grep -q SourceSnapshotUnavailable "$root/report.$i" || fail "concurrent snapshot $i"
    done
    cd "$root/shared"
    passes 0 "after concurrent runs"
  '').overrideAttrs {
    passthru.bloomery = ["CLI-CHECK-SNAPSHOT-007" "CLI-CHECK-SNAPSHOT-008" "CLI-CHECK-SNAPSHOT-009" "CLI-CHECK-SNAPSHOT-012" "CLI-CHECK-SNAPSHOT-013"];
  }
