{
  pkgs,
  runner,
  nativeBuildInputs,
}: let
  compiler = pkgs.writeShellScript "drop-test" ''
    set -eu
    echo "$2" >> calls
    if [[ $2 == _bloomery_shared.rs ]]; then
      # Keep the same count and leaf names, but move a test to a different module.
      sed 's/mod nested/mod other/' tests/a.rs > substitute.rs
      sed -i 's|tests/a.rs|substitute.rs|' "$2"
    fi
    exec ${pkgs.rustc}/bin/rustc "$@"
  '';
in
  pkgs.runCommand "single-missing" {
    inherit nativeBuildInputs;
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-096"];
  } ''
    mkdir tests
    echo 'mod nested { #[test] #[ignore] fn lost() {} }' > tests/a.rs
    cat > tests/b.rs <<'RS'
    #[cfg(any())] #[test] fn absent() {}
    #[cfg(any())] mod disabled { #[test] fn absent() {} }
    #[test] fn present() {}
    RS
    RUSTC=${compiler} ${runner} 30 serial --single-program tests/*.rs -- --edition=2021 | tee log
    diff -u <(printf '%s\n' _bloomery_shared.rs tests/a.rs) calls
    grep -Fx 'Own test program for tests/a.rs: missing combined test a::nested::lost' log
    grep -F '"binary":"a","test":"nested::lost","status":"ignored"' log
    grep -F '"binary":"b","test":"present","status":"ok"' log
    touch "$out"
  ''
