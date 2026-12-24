{
  pkgs,
  cli,
}: let
  scenario = import ./scenario.nix {inherit pkgs cli;};
in
  (scenario "checkout" ''
    mkdir "$root/checkout" && cd "$root/checkout"
    fixture 'printf ok > \$out'
    echo data > data
    repository
    echo dirty >> data
    passes 2 "first dirty run"
    passes 0 "unchanged dirty tree"
    # The content and the commit time decide the record, not the commit.
    GIT_COMMITTER_DATE="$(git log -1 --format=%cI)" git -c user.name=fixture \
      -c user.email=fixture@example.org commit --quiet --allow-empty -m empty
    passes 0 "another commit under the same content"
    echo ignored > untracked
    passes 0 "untracked file that Git checkouts do not read"
    git add untracked
    passes 2 "staged file"
    git -c user.name=fixture -c user.email=fixture@example.org commit --quiet -am again
    passes 2 "committing gives the content a revision"
    passes 0 "unchanged clean checkout"

    # A locked reference carries no dirty revision, so a flake that reads one
    # is evaluated in place.
    mkdir "$root/stamped" && cd "$root/stamped"
    fixture 'printf ok > \$out'
    sed -i 's/report = mk "report" ".*";/report = mk "report" (if self ? dirtyRev then throw "dirty" else "printf ok > \\$out");/' flake.nix
    echo data > data
    repository
    echo dirty >> data
    check && fail "a dirty tree passed a check that refuses one"
    grep -q 'reads the dirty revision' "$root/report" || fail "no notice for dirtyRev"
    sed -i 's/(if self ? dirtyRev .*);$/("printf ok > \\$out # " + (self.shortRev or self.dirtyShortRev));/' flake.nix
    check || fail "dirty short revision"
    grep -q 'reads the dirty revision' "$root/report" || fail "no notice for dirtyShortRev"
  '').overrideAttrs {
    passthru.bloomery = ["CLI-CHECK-SNAPSHOT-001" "CLI-CHECK-SNAPSHOT-004" "CLI-CHECK-SNAPSHOT-005"];
  }
