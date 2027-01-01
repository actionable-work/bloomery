{
  pkgs,
  lib,
  ...
}: let
  fixture =
    pkgs.runCommand "bloomery-nix-cli-fixture" {
      nativeBuildInputs = [pkgs.stdenv.cc];
    } ''
      mkdir -p "$out/bin"
      ${pkgs.rustc}/bin/rustc --edition=2024 ${./test-fixtures/nix-cli.rs} -o "$out/bin/nix-cli-fixture"
    '';
in {
  test.runTools = ["cargo" "rustc"];
  testOnlyFileset = lib.fileset.unions [
    ./src/check_command/admission/tests.rs
    ./src/check_command/admission/throughput.rs
    ./src/check_command/test_support.rs
    ./src/check_command/test_support
    ./src/check_command/tests.rs
    ./src/check_command/tests
  ];
  # Bound concurrent subprocess fixtures on hosts with many logical CPUs.
  test.env.RUST_TEST_THREADS = "4";
  test.env.BLOOMERY_TEST_GIT = "${pkgs.git}/bin/git";
  # Only profiling uses a real evaluator. Keep the fixture's builder inert.
  test.env.BLOOMERY_PROFILE_FIXTURE = toString (pkgs.writeShellScript "profile-fixture" ''
    if [[ "$1" == --version ]]; then
      exec ${pkgs.nix}/bin/nix --version
    fi
    if [[ "$NIX_SHOW_STATS_PATH" != */eval-stats-*.json ]]; then
      exec ${fixture}/bin/nix-cli-fixture "$@"
    fi
    echo profile >> "$PWD.profiles"
    export HOME="$NIX_SHOW_STATS_PATH.home"
    export NIX_CONF_DIR="$HOME/etc" NIX_STORE_DIR="$HOME/store"
    export NIX_STATE_DIR="$HOME/var/nix" NIX_LOCALSTATE_DIR="$HOME/var" NIX_LOG_DIR="$HOME/var/log"
    export NIX_CONFIG="experimental-features = nix-command flakes"
    exec ${pkgs.nix}/bin/nix "$@"
  '');
  test.env.BLOOMERY_NIX_FIXTURE = "${fixture}/bin/nix-cli-fixture";
}
