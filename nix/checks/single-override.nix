{
  pkgs,
  enabled,
}: let
  compiler = pkgs.writeShellScript "wrap-test-compiler" ''
    set -eu
    ${pkgs.rustc}/bin/rustc "$@"
    binary=''${!#}
    if [[ $binary == _test_* ]]; then
      mv "$binary" "$binary.saved"
      ln -s "$binary.saved" "$binary"
    fi
  '';
in
  enabled.overrideAttrs {
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-091"];
    RUSTC = compiler;
    postUnpack = ''
      for name in a ba; do
        sed -i "s/panic!()/std::fs::write(\"ran-$name\", b\"ok\").unwrap()/" tests/$name.rs
      done
    '';
    postCheck = ''
      for name in a ba; do
        ./_test_$name.saved --ignored
        test -s ran-$name
      done
    '';
  }
