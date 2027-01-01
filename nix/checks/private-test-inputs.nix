{
  pkgs,
  lib,
  workspace,
}: let
  # Inspect the selected trees. The check needs no compiled artifacts.
  verify = dir: files: let
    manifest = builtins.fromTOML (builtins.readFile (dir + "/Cargo.toml"));
    inherit (manifest.package) name version;
    library = workspace.crates."${name}-${version}".src;
    tests = workspace.checks."${name}:test".src;
    allTargets = workspace.checks."${name}:unused-dependencies".src;
  in ''
    test -f ${library}/src/lib.rs
    for file in ${lib.escapeShellArgs files}; do
      if [[ -e ${library}/src/$file || ! -f ${tests}/src/$file || ! -f ${allTargets}/src/$file ]]; then
        echo "unexpected source selection for ${name}/src/$file" >&2
        exit 1
      fi
    done
  '';
in
  pkgs.runCommand "bloomery-private-test-inputs" {
    passthru.bloomery = ["REPOSITORY-LAYOUT-STRUCTURE-014"];
  } ''
    ${verify ../../packages/rust/libs/cli/cli-app [
      "commands/daemon/tests.rs"
      "commands/skill/tests.rs"
    ]}
    ${verify ../../packages/rust/libs/cli/check-command [
      "check_command/admission/tests.rs"
      "check_command/admission/throughput.rs"
      "check_command/test_support.rs"
      "check_command/test_support/subprocess.rs"
      "check_command/tests.rs"
      "check_command/tests/execution.rs"
    ]}
    ${verify ../../packages/rust/libs/shared/evidence ["tree_tests.rs" "wait_tests.rs"]}
    ${verify ../../packages/rust/libs/shared/lint-scanning ["tree_tests.rs"]}
    ${verify ../../packages/rust/libs/shared/unused-deps ["tests.rs"]}
    touch "$out"
  ''
