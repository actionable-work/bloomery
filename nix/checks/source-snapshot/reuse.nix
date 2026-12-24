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
    passes 2 "first run"
    echo second > .jj/working_copy
    passes 0 "unchanged directory"
    cp -a . "$root/second"
    cd "$root/second"
    echo third > .jj/working_copy
    passes 0 "second workspace with the same content"
    echo datb > data
    passes 2 "one changed byte"
    echo new > untracked
    passes 2 "new untracked file"
    chmod +x data
    passes 2 "changed executable bit"
    NIX_CONFIG="$NIX_CONFIG
    max-call-depth = 9000" passes 2 "changed setting"
    NIX_FIXTURE_VERSION=newer passes 2 "changed Nix version"
    passes 0 "original settings and version"
  '').overrideAttrs {
    passthru.bloomery = ["CLI-CHECK-SNAPSHOT-001" "CLI-CHECK-SNAPSHOT-004" "CLI-CHECK-SNAPSHOT-006"];
  }
