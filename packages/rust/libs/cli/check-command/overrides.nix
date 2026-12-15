{pkgs, ...}: let
  fixture =
    pkgs.runCommand "bloomery-nix-cli-fixture" {
      nativeBuildInputs = [pkgs.stdenv.cc];
    } ''
      mkdir -p "$out/bin"
      ${pkgs.rustc}/bin/rustc --edition=2024 ${./test-fixtures/nix-cli.rs} -o "$out/bin/nix-cli-fixture"
    '';
in {
  # Only profiling uses a real evaluator. Keep the fixture's builder inert.
  test.env.BLOOMERY_PROFILE_FIXTURE = toString (pkgs.writeShellScript "profile-fixture" ''
    if [[ "$NIX_SHOW_STATS_PATH" != */eval-stats.json ]]; then
      exec ${fixture}/bin/nix-cli-fixture "$@"
    fi
    echo profile >> "$PWD.profiles"
    export HOME="$PWD.home" NIX_CONF_DIR="$PWD.home/etc" NIX_STORE_DIR="$PWD.home/store"
    export NIX_STATE_DIR="$HOME/var/nix" NIX_LOCALSTATE_DIR="$HOME/var" NIX_LOG_DIR="$HOME/var/log"
    export NIX_CONFIG="experimental-features = nix-command flakes"
    exec ${pkgs.nix}/bin/nix "$@"
  '');
  test.env.BLOOMERY_NIX_FIXTURE = "${fixture}/bin/nix-cli-fixture";
}
