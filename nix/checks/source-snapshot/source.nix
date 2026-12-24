{
  pkgs,
  cli,
}: let
  scenario = import ./scenario.nix {inherit pkgs cli;};
in
  (scenario "source" ''
    # Settings and filters that would change contents must not reach the store.
    cat > .gitconfig <<CONFIG
    [core]
      autocrlf = true
      excludesFile = $root/excludes
    [filter "upper"]
      clean = tr a-z A-Z
      required = true
    CONFIG
    echo '*.ignored-globally' > excludes
    mkdir plain && cd plain
    fixture 'printf ok > \$out'
    printf 'ignored\nx.ignored-globally\n' > .gitignore
    printf '* text eol=lf filter=upper\nsecret export-ignore\n' > .gitattributes
    echo ignored > ignored
    echo also > x.ignored-globally
    echo secret > secret
    printf 'a\r\nb\r\n' > 'crlf file'
    echo run > run && chmod +x run
    ln -s run link && ln -s nowhere dangling
    mkdir -p empty deep/er/empty nested only-git/.git .jj/repo
    echo jj > .jj/repo/store
    git -C nested init --quiet && echo inner > nested/inner
    head -c 3000000 /dev/zero > large
    # Git variables, as inside a hook, do not reach the private repository.
    export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.bare GIT_CONFIG_VALUE_0=true
    export GIT_CONFIG_PARAMETERS="'core.sparseCheckout=true'"
    passes 2 "directory"
    unset GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0 GIT_CONFIG_PARAMETERS
    reports rev=none modified=0 "directory without a revision or time"
    mkdir "$root/expected" && cp -a . "$root/expected"
    rm -rf "$root/expected/.jj" "$root/expected/nested/.git" "$root/expected/only-git/.git"
    same_source "path:$root/expected" full

    # A flake that names the time reads the newest one, as in place.
    echo '# lastModified' > stamp.nix
    touch -d 2030-01-02T00:00:00Z large
    passes 2 "dated directory"
    reports rev=none "modified=$(date -d 2030-01-02T00:00:00Z +%s)" "newest modification"

    # A damaged repository is rebuilt.
    find "$XDG_CACHE_HOME"/bloomery/snapshot/*/repo/.git/objects -type f |
      while read -r object; do chmod u+w "$object" && : > "$object"; done
    echo after-damage > run
    passes 2 "damaged repository"
    ! grep -q SourceSnapshotUnavailable "$root/report" || fail "damaged repository read in place"

    mkdir "$root/checkout" && cd "$root/checkout"
    mkdir sub && cd sub
    fixture 'printf ok > \$out'
    cd ..
    echo tracked > tracked && echo gone > gone && echo run > run && chmod +x run
    ln -s run link
    repository
    echo edited >> tracked && rm gone && echo untracked > untracked
    cd sub
    passes 2 "dirty subdirectory flake"
    reports rev=none "modified=$(git log -1 --format=%ct)" "dirty checkout"
    same_source "git+file://$root/checkout?dir=sub" full

    cd "$root/checkout"
    git add -A && git -c user.name=fixture -c user.email=fixture@example.org commit --quiet -m clean
    cd sub
    passes 2 "clean checkout"
    reports "rev=$(git rev-parse HEAD)" "modified=$(git log -1 --format=%ct)" "clean checkout"
    git -c user.name=fixture -c user.email=fixture@example.org commit --quiet --allow-empty -m tip
    git clone --quiet --depth 1 "file://$root/checkout" "$root/shallow"
    cd "$root/shallow/sub"
    passes 2 "shallow clone"
    reports "rev=$(git rev-parse HEAD)" "modified=$(git log -1 --format=%ct)" "shallow clone"

    # A clean checkout whose bytes differ from Git's objects stays in place.
    mkdir "$root/converted" && cd "$root/converted"
    fixture 'printf ok > \$out'
    echo '* text eol=crlf' > .gitattributes
    echo line > line
    repository
    rm line && git checkout --quiet line
    check || fail "converted checkout"
    grep -q 'SourceSnapshotUnavailable' "$root/report" || fail "no notice"
    grep -q 'Git checks out other bytes' "$root/report" || fail "no reason"
    same_source "git+file://$root/converted" full

    cd "$root/plain"
    PATH=$root/bin:${pkgs.nix}/bin:${pkgs.coreutils}/bin check || fail "without git"
    grep -q 'git is not available' "$root/report" || fail "no missing git notice"
  '').overrideAttrs {
    passthru.bloomery = ["CLI-CHECK-SNAPSHOT-002" "CLI-CHECK-SNAPSHOT-003" "CLI-CHECK-SNAPSHOT-005" "CLI-CHECK-SNAPSHOT-014" "CLI-CHECK-SNAPSHOT-015"];
  }
