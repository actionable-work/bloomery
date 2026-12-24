# Scenarios of `bloomery check` against real Nix, counting evaluations: the
# fixture flake traces each record it evaluates, with the source Nix copied.
{
  pkgs,
  cli,
}: let
  prelude = ''
    export HOME=$PWD XDG_CACHE_HOME=$PWD/cache NIX_REMOTE=local
    export NIX_STORE_DIR=$PWD/store NIX_STATE_DIR=$PWD/state NIX_LOG_DIR=$PWD/log
    export NIX_LOCALSTATE_DIR=$PWD/var NIX_CONF_DIR=$PWD/etc
    export NIX_CONFIG="experimental-features = nix-command flakes
    sandbox = false
    build-users-group =
    substituters =
    accept-flake-config = true"
    unset BLOOMERY_DAEMON_SOCKET
    root=$PWD
    export realNix=$(command -v nix)
    mkdir bin
    cat > bin/nix <<'WRAPPER'
    #!${pkgs.runtimeShell}
    printf '%s\n' "$*" >> "$HOME/calls"
    [[ $1 != --version || -z ''${NIX_FIXTURE_VERSION-} ]] || echo "$NIX_FIXTURE_VERSION"
    exec "$realNix" "$@" 2> >(tee -a "$HOME/traces" >&2)
    WRAPPER
    chmod +x bin/nix
    export PATH="$root/bin:$PATH"

    # A workspace whose one check is built by the shell snippet in $1.
    fixture() {
      mkdir -p .bloomery
      echo 'version = 4' > .bloomery/config.toml
      echo '{"version":7,"nodes":{"root":{}},"root":"root"}' > flake.lock
      cp -f ${../../../lib/check-catalog.nix} catalog.nix
      chmod u+w catalog.nix
      cat > flake.nix <<FLAKE
    {
      outputs = {self}: let
        system = "x86_64-linux";
        mk = name: script: derivation {
          inherit name system;
          builder = "${pkgs.runtimeShell}";
          args = ["-c" script];
          src = "\''${self}";
        };
        read = name: builtins.readFile (mk name "printf generated > \\\$out");
        records = import ./catalog.nix { lib = {}; };
        checks = {
          "core:treefmt-check" = mk "format" "printf ok > \\\$out";
          report = mk "report" "$1";
        };
        # Traced where the flake is evaluated, not where a record is cached.
        # The names are spelled apart so that no file here mentions the time.
        modified = self.sourceInfo.\''${"last" + "Modified"} or "none";
        traced = builtins.trace "forced source=\''${self.outPath} rev=\''${self.rev or "none"} modified=\''${toString modified}";
        catalog = records.catalog {
          inherit system checks;
          formatter = null;
          projectChecks = builtins.attrNames checks;
          baseline = [];
          healthSources = null;
        };
      in {
        src = self.outPath;
        checks.x86_64-linux = checks;
        bloomeryCatalog.x86_64-linux = traced catalog;
        bloomeryStrictCatalog.x86_64-linux = traced catalog;
        bloomeryPlan.x86_64-linux = traced (records.plan { inherit system checks; });
        bloomeryStrictPlan.x86_64-linux = traced (records.plan { inherit system checks; });
      };
    }
    FLAKE
    }
    check() {
      : > "$root/traces"
      timeout 300 ${cli} check --no-write --check 'nix:*' --json > "$root/report" 2>&1
    }
    fail() {
      echo "FAILED: $1"
      cat "$root/report" "$root/traces"
      grep -o 'path:[^ ]*\|git+file:[^ ]*' "$root/calls" | tail -6
      exit 1
    }
    # The check passes and Nix forces the flake outputs $1 times.
    passes() {
      check || fail "$2: check failed"
      [[ $(grep -c 'forced source=' "$root/traces") == "$1" ]] || fail "$2: expected $1 evaluations"
    }
    # The last evaluation saw revision $1 and time $2.
    reports() {
      grep -q "forced source=[^ ]* $1 $2" "$root/traces" || fail "$3: not $1 $2"
    }
    # Nix reads the same source from the snapshot as from $1.
    same_source() {
      local snapshot expected
      snapshot=$(sed -n 's/.*forced source=\([^ "]*\).*/\1/p' "$root/traces" | head -1)
      expected=$("$realNix" eval --raw "$1#src" 2>/dev/null) || fail "cannot read $1"
      [[ $snapshot == "$expected" ]] || fail "snapshot source $snapshot differs from $expected of $1"
      [[ $2 != full ]] || "$realNix" path-info "$snapshot" >/dev/null || fail "no source"
    }
    repository() {
      git init --quiet && git add -A &&
        git -c user.name=fixture -c user.email=fixture@example.org commit --quiet -m fixture
    }
  '';
in
  name: script:
    pkgs.runCommand "source-snapshot-${name}" {
      nativeBuildInputs = [pkgs.nix pkgs.gitMinimal pkgs.sqlite];
    } ''
      ${prelude}
      ${script}
      mkdir "$out"
    ''
