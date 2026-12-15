{
  pkgs,
  lib,
}: let
  fixture = import ./fixture.nix {inherit pkgs lib;};
in
  (import ./assets.nix {inherit pkgs fixture;})
  // {
    "core:builder-staging-modes" = import ./staging-modes.nix {inherit pkgs lib fixture;};
    "core:crate-archives-layout" = import ./layout.nix {inherit fixture;};
    "core:crate-archives-reproducible" = import ./reproducible.nix {inherit fixture;};
    "core:crate-archives-closure" = import ./closure.nix {inherit pkgs fixture;};
    "core:crate-archives-staging" = import ./staging.nix {inherit fixture;};
    "core:crate-archives-contract" =
      fixture.check "contract" {
        passthru.bloomery = [
          "NIXLIB-GRAPH-DERIVATIONS-028"
          "NIXLIB-GRAPH-ARCHIVES-017"
          "NIXLIB-GRAPH-ARCHIVES-018"
          "NIXLIB-GRAPH-ARCHIVES-019"
          "NIXLIB-GRAPH-ARCHIVES-020"
        ];
      } ''
        driver=${fixture.tools.artifacts}/bin/bloomery-artifacts
        jq -e --arg out "${fixture.a}" '
          .version == 1 and .crate == "a" and .links == [] and
          .metaArchive == ($out + "/meta.tar.zst") and .libArchive == ($out + "/lib.tar.zst")
        ' ${fixture.a}/nix-support/meta.json
        test ! -e ${fixture.a}/nix-support/meta.sh
        export PKG_NAME=example CRATE_NAME=example
        mkdir -p rustc left/lib right/lib unknown/nix-support
        touch rustc/libexample.rlib
        if IS_PROC_MACRO=0 RUSTC_OUT=rustc EXTRA_TYPES="" "$driver" package \
            '{"suffix":"","topcoat":"","assets":[]}' 2>error; then fail "accepted missing rmeta"; fi
        grep -F 'example: missing rustc/libexample.rmeta' error

        printf a > left/lib/libloose.rlib
        printf b > right/lib/libloose.rlib
        "$driver" stage '[]' staged link left
        test -L staged/libloose.rlib
        cmp left/lib/libloose.rlib staged/libloose.rlib
        if "$driver" stage '[]' conflict link left right 2>error; then fail "overwrote loose library"; fi
        grep -F 'example: conflict' error
        grep -F conflict/libloose.rlib error

        echo '{"version":2}' > unknown/nix-support/meta.json
        echo unknown > unknown/nix-support/deps-closure
        if "$driver" stage '[]' bad meta unknown 2>error; then fail "accepted unknown version"; fi
        grep -F 'unsupported metadata version in unknown/nix-support/meta.json' error
      '';
  }
