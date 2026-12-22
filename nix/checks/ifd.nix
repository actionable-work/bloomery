{
  pkgs,
  cli,
}:
pkgs.runCommand "planning-ifd" {
  nativeBuildInputs = [pkgs.nix pkgs.gitMinimal];
  passthru.bloomery = ["CLI-CHECK-EVAL-040" "CLI-CHECK-EVAL-041" "CLI-CHECK-EVAL-042" "CLI-CHECK-EVAL-043" "CLI-CHECK-EVAL-044"];
  inherit cli;
  catalogSource = ../../lib/check-catalog.nix;
} ''
  export HOME=$PWD XDG_CACHE_HOME=$PWD/cache NIX_REMOTE=local
  export NIX_STORE_DIR=$PWD/store NIX_STATE_DIR=$PWD/state NIX_LOG_DIR=$PWD/log
  export NIX_LOCALSTATE_DIR=$PWD/var NIX_CONF_DIR=$PWD/etc
  export NIX_CONFIG="experimental-features = nix-command flakes
  sandbox = false
  build-users-group =
  substituters =
  accept-flake-config = true"
  unset BLOOMERY_DAEMON_SOCKET
  mkdir -p workspace/.bloomery
  cd workspace
  echo 'version = 4' > .bloomery/config.toml
  echo '{"version":7,"nodes":{"root":{}},"root":"root"}' > flake.lock
  fixture() {
    cat > flake.nix <<FLAKE
  {
    outputs = _: let
      system = "x86_64-linux";
      mk = name: derivation {
        inherit name system;
        builder = "${pkgs.runtimeShell}";
        args = ["-c" "printf generated > \$out"];
      };
      read = name: builtins.readFile (mk name);
      checks = { "core:treefmt-check" = mk "format"; } // ($1);
      records = import ./catalog.nix { lib = {}; };
      exceptions = builtins.attrNames ((builtins.fromTOML (builtins.readFile ./.bloomery/config.toml)).checks.allowIFD or {});
    in { checks.x86_64-linux = checks; } // (if builtins.pathExists ./catalog.nix then rec {
      bloomeryCatalog = bloomeryStrictCatalog;
      bloomeryStrictCatalog.x86_64-linux = records.catalog {
        inherit system checks;
        formatter = null;
        projectChecks = builtins.attrNames checks;
        baseline = [];
        healthSources = null;
      };
      bloomeryPlan.x86_64-linux = records.plan { inherit system checks; };
      bloomeryStrictPlan.x86_64-linux = records.plan { inherit system; checks = builtins.removeAttrs checks exceptions; };
      bloomeryExemptPlan.x86_64-linux = records.plan { inherit system; checks = builtins.intersectAttrs (builtins.listToAttrs (map (name: { inherit name; value = null; }) exceptions)) checks; };
    } else {});
  }
  FLAKE
  }
  check() {
    timeout 180 "$cli" check --no-write --check 'nix:*' --json "$@" > ../report 2>&1
  }
  failures=0
  reject() {
    result=0
    check || result=$?
    if [[ $result == 0 || $result == 124 ]] ||
       ! grep -Fq "$1" ../report || ! grep -Fq "$2" ../report ||
       ! grep -Fq allow-import-from-derivation ../report ||
       [[ -n $(find "$NIX_STORE_DIR" -maxdepth 1 -type f -name "*-$2" -print -quit) ]]; then
      echo "Failed rejection $1 $2 (exit $result)"
      cat ../report
      failures=1
    fi
    cat ../report >> "$out"
  }
  fixture 'builtins.seq (read "set-source") { normal = mk "normal"; }'
  reject checks.allowWorkspaceIFD set-source
  fixture '{ report = mk "generic" // { bloomeryCutoff.inputs = [(mk (read "generic-source"))]; }; }'
  reject "Check report " generic-source
  cp "$catalogSource" catalog.nix
  fixture 'builtins.seq (read "set-source") { normal = mk "normal"; }'

  reject checks.allowWorkspaceIFD set-source
  fixture '{ report = mk "report" // { bloomeryCutoff.inputs = [(mk (read "cutoff-source"))]; }; }'
  reject "Check report " cutoff-source
  grep -Fq "flake.nix:" ../report || { cat ../report; failures=1; }
  if grep -q "older Bloomery library" ../report; then failures=1; fi
  fixture '{ report = mk "partial"; }'
  sed -i '/bloomeryStrictPlan.x86_64-linux/d; s/bloomeryStrictCatalog.x86_64-linux/bloomeryCatalog.x86_64-linux/; /bloomeryCatalog = bloomeryStrictCatalog/d' flake.nix
  check || { cat ../report; failures=1; }
  grep -q "catalog without the Nix evaluation cache" ../report || { cat ../report; failures=1; }
  grep -q "plan without the Nix evaluation cache" ../report || { cat ../report; failures=1; }
  sed -i 's/entry = builtins.addErrorContext .*;/entry = evaluatedDerivation value;/' catalog.nix
  grep -q "entry = evaluatedDerivation value;" catalog.nix
  fixture '{ report = mk (read "old-source"); }'
  sed -i '/bloomeryStrictPlan.x86_64-linux/d' flake.nix
  reject "Check report " old-source
  grep -q 'upgrade the flake input before adding the key' ../report
  grep -q 'Nix stops at the first violation' ../report
  fixture '{ report = mk (read "override-source"); }'
  sed -i '1a nixConfig.allow-import-from-derivation = true;' flake.nix
  reject checks.allowWorkspaceIFD nixConfig.allow-import-from-derivation
  mkdir -p "$HOME/.local/share/nix"
  echo '{"allow-import-from-derivation":{"true":true}}' > "$HOME/.local/share/nix/trusted-settings.json"
  NIX_CONFIG="$NIX_CONFIG
  accept-flake-config = false" reject checks.allowWorkspaceIFD nixConfig.allow-import-from-derivation
  test -z "$(find "$NIX_STORE_DIR" -maxdepth 1 -name '*-override-source' -print -quit)"
  # Confirm the trusted setting really overrides the command line outside Bloomery.
  NIX_CONFIG="$NIX_CONFIG
  accept-flake-config = false" timeout 180 nix eval --option allow-import-from-derivation false --raw .#checks.x86_64-linux.report.drvPath >/dev/null
  # Force a content-addressed derivation at evaluation time only.
  fixture 'builtins.seq (derivation { inherit system; name = "feature"; builder = "/bin/false"; __contentAddressed = true; outputHashMode = "recursive"; outputHashAlgo = "sha256"; }).drvPath { normal = mk "normal"; }'
  sed -i '1a nixConfig.extra-experimental-features = [ "ca-derivations" ];' flake.nix
  check || { cat ../report; failures=1; }
  fixture 'builtins.seq (read "workspace-source") { normal = mk "normal"; }'
  echo 'checks.allowWorkspaceIFD = " "' >> .bloomery/config.toml
  if check || ! grep -q 'checks.allowWorkspaceIFD requires a nonblank reason' ../report; then
    cat ../report
    failures=1
  fi
  sed -i 's/= " "/= "Import patched inputs"/' .bloomery/config.toml
  check || { cat ../report; failures=1; }
  grep -q 'checks.allowWorkspaceIFD turns off' ../report || { cat ../report; failures=1; }
  cp -f "$catalogSource" catalog.nix
  chmod u+w catalog.nix
  printf 'version = 4\n[checks.allowIFD]\nreport = "Read schema"\n' > .bloomery/config.toml
  fixture '{ report = mk (read "schema-source"); sibling = mk (read "sibling-source"); }'
  reject "Check sibling " sibling-source
  fixture '{ report = mk (read "schema-source"); normal = mk "normal"; }'
  sed -i '1a checks.evalCost.enable = true' .bloomery/config.toml
  check --eval-costs=enforce || { cat ../report; failures=1; }
  echo 'version = 4' > .bloomery/config.toml
  echo 'checks.allowIFD.report = "Read schema"' >> .bloomery/config.toml
  # Only the split records can supply these checks.
  sed -i 's|checks.x86_64-linux = checks;|checks.x86_64-linux = checks // { normal = throw "lost strict record"; report = throw "lost exempt record"; };|' flake.nix
  check || { cat ../report; failures=1; }
  # Warm the flake cache on a clean commit with permission, then use the
  # strict CLI on the same commit. The source is already in the store.
  echo 'version = 4' > .bloomery/config.toml
  fixture '{ report = mk (read "cached-source"); }'
  git init -q
  git add flake.nix flake.lock catalog.nix .bloomery/config.toml
  git -c user.name=fixture -c user.email=fixture@example.org commit -qm fixture
  nix derivation show --option allow-import-from-derivation true .#bloomeryPlan.x86_64-linux >/dev/null
  if check || ! grep -q 'Check report .*cached-source' ../report; then
    cat ../report
    failures=1
  fi
  # Even the strict installable can be requested with permissive options.
  nix derivation show --option allow-import-from-derivation true .#bloomeryStrictPlan.x86_64-linux >/dev/null
  if check || ! grep -q 'Check report .*cached-source' ../report; then
    cat ../report
    failures=1
  fi
  # Observe evaluation inside the record, independently of CLI flags.
  fixture '{ report = mk "report"; normal = mk "normal"; }'
  echo 'checks.allowIFD.report = "Read schema"' >> .bloomery/config.toml
  sed -i 's/json = builtins.toJSON value;/json = builtins.trace ("forced-" + field) (builtins.toJSON value);/' catalog.nix
  git -c user.name=fixture -c user.email=fixture@example.org commit -qam cache
  mkdir ../bin
  export realNix=$(command -v nix)
  cat > ../bin/nix <<'WRAPPER'
  #!${pkgs.runtimeShell}
  "$realNix" "$@" 2> >(tee -a "$HOME/traces" >&2)
  WRAPPER
  chmod +x ../bin/nix
  export PATH="$HOME/bin:$PATH"
  check || { cat ../report; failures=1; }
  grep -q forced-catalog ../traces
  test "$(grep -c forced-plan ../traces)" = 2
  : > ../traces
  check || { cat ../report; failures=1; }
  if grep -q forced- ../traces; then
    cat ../traces
    failures=1
  fi
  exit "$failures"
''
