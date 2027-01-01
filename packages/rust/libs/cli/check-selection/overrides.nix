{pkgs, ...}: {
  test.nativeBuildInputs = [pkgs.nix];
  test.env.preCheck = ''
    export HOME="$TMPDIR" NIX_CONF_DIR="$TMPDIR/etc"
    export NIX_REMOTE="local?root=$TMPDIR/producer"
    export NIX_CONFIG="experimental-features = nix-command
    build-users-group =
    require-sigs = false
    substituters = file://$TMPDIR/cache"
    echo success > "$TMPDIR/run-output"
    cached=$(nix-store --add "$TMPDIR/run-output")
    nix copy --to "file://$TMPDIR/cache" "$cached"
    export BLOOMERY_CACHED_RUN="$cached" NIX_REMOTE="local?root=$TMPDIR/file-cache-hit/consumer"
  '';
}
