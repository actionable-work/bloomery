{
  pkgs,
  bloomery,
}: let
  # Test data only. Consumers supply their own pinned database.
  database = pkgs.fetchFromGitHub {
    owner = "RustSec";
    repo = "advisory-db";
    rev = "2323c63f77d303c73888f7f2304ea09b988dc4b0";
    hash = "sha256-1lPGwJCLccp9KOQKVIciJgYxJoj6RA5rZ7zRkz0YFsk=";
  };
  workspace = bloomery.mkWorkspace {
    root = ../../tests/basic-workspace;
    source.members = ["bin-calc" "bin-report"];
    checks.enable = true;
    checks.vulnerabilities.enable = true;
    rustsecAdvisoryDb = database;
  };
  index = member: let
    check = workspace.checks."${member}:vulnerabilities";
    input = builtins.fromJSON (builtins.unsafeDiscardStringContext check.policyJSON);
  in
    assert input.policy.config.index == builtins.unsafeDiscardStringContext (toString check.index);
      check.index;
in {
  "core:rustsec-database" = assert (index "bin-calc").drvPath == (index "bin-report").drvPath;
    pkgs.runCommand "rustsec-database" {
      passthru.bloomery = ["NIXLIB-GRAPH-POLICY-033" "NIXLIB-GRAPH-POLICY-034"];
    } ''
      set -o pipefail
      cd ${database}
      find crates rust -name '*.md' -printf '%f\n' | sed 's/\.md$//' | sort > "$TMPDIR/expected"
      cut -f2- ${index "bin-calc"} | ${pkgs.jq}/bin/jq -r .id | sort > "$out"
      test -s "$out"
      diff -u "$TMPDIR/expected" "$out"
    '';
}
