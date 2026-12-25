{
  pkgs,
  cli,
}: let
  scenario = import ./scenario.nix {inherit pkgs cli;};
in
  (scenario "reuse" ''
    mkdir plain && cd plain
    fixture 'printf ok > \$out'
    echo data > data
    # A Jujutsu workspace rewrites its own state between runs.
    mkdir .jj && echo first > .jj/working_copy
    # Count direct metadata queries separately from the flake record reads.
    metadata_calls() {
      grep -Ec '^derivation show (/|--stdin)' "$root/calls" || true
    }
    passes 2 "first run"
    [[ $(metadata_calls) == 1 ]] || fail "expected one cold metadata query"
    echo second > .jj/working_copy
    passes 0 "unchanged directory"
    [[ $(metadata_calls) == 1 ]] || fail "repeated metadata query on unchanged plan"
    cp -a . "$root/second"
    cd "$root/second"
    echo third > .jj/working_copy
    passes 0 "second workspace with the same content"
    echo datb > data
    before=$(metadata_calls)
    passes 2 "one changed byte"
    [[ $(metadata_calls) == $((before+1)) ]] || fail "changed derivations need fresh metadata"
    echo new > untracked
    passes 2 "new untracked file"
    chmod +x data
    passes 2 "changed executable bit"
    NIX_CONFIG="$NIX_CONFIG
    max-call-depth = 9000" passes 2 "changed setting"
    NIX_FIXTURE_VERSION=newer passes 2 "changed Nix version"
    passes 0 "original settings and version"
  '').overrideAttrs {
    passthru.bloomery = ["CLI-CHECK-SNAPSHOT-001" "CLI-CHECK-SNAPSHOT-004" "CLI-CHECK-SNAPSHOT-006" "CLI-CHECK-SNAPSHOT-016"];
  }
