{
  pkgs,
  fixture,
}: let
  inherit (fixture) crate check builders tools;
  provider = name: content:
    crate name "" {
      override.assetDirs = ["templates"];
      src = pkgs.runCommand "${name}-src" {} ''
        mkdir -p "$out"/{src,assets/nested,static,public,templates}
        printf '[package]\nname = "${name}"\nversion = "0.1.0"\n' > "$out/Cargo.toml"
        touch "$out/src/lib.rs"
        echo ${content} > "$out/assets/nested/common.txt"
        echo ${name} > "$out/static/${name}.txt"
        echo dep > "$out/assets/priority"
        echo dep > "$out/assets/local"
        echo ${name} > "$out/public/${name}.txt"
        echo ${name} > "$out/templates/${name}.txt"
      '';
    };
  left = provider "left" "shared";
  right = provider "right" "shared";
  other = provider "other" "different";
  bridge = crate "bridge" "" {dependencies = [left];};
  app = builders.buildBinWith {} {
    binName = "viewer";
    pkg = {
      name = "viewer";
      version = "0.1.0";
      isWorkspace = true;
      crateName = "viewer";
    };
    entry = "src/main.rs";
    edition = "2021";
    dependencies = [right bridge];
    workspaceAssets = pkgs.runCommand "workspace-assets" {} ''
      mkdir "$out"
      echo workspace > "$out/priority"
      echo workspace > "$out/extra"
    '';
    src = pkgs.runCommand "viewer-source" {} ''
      mkdir -p "$out"/{src,assets}
      echo 'fn main() {}' > "$out/src/main.rs"
      echo local > "$out/assets/local"
      echo local > "$out/assets/explicit"
    '';
    override.assets = [
      {
        name = "explicit";
        path = pkgs.writeText "override" "explicit";
      }
    ];
  };
in {
  "core:binary-assets-merge" =
    check "binary-assets-merge" {
      passthru.bloomery = [
        "NIXLIB-GRAPH-ASSETS-027"
        "NIXLIB-GRAPH-ASSETS-028"
        "NIXLIB-GRAPH-ASSETS-030"
      ];
    } ''
      for dir in assets static public templates; do
        diff -r ${app}/bin/"$dir" ${app}/share/viewer/"$dir"
      done
      for dir in static public templates; do
        for name in left right; do
          grep -qx "$name" "${app}/bin/$dir/$name.txt"
        done
      done
      grep -qx shared ${app}/bin/assets/nested/common.txt
      grep -qx workspace ${app}/bin/assets/extra
      grep -qx dep ${app}/bin/assets/priority
      grep -qx local ${app}/bin/assets/local
      grep -qx explicit ${app}/bin/assets/explicit
    '';
  "core:binary-assets-conflict" =
    check "binary-assets-conflict" {
      passthru.bloomery = ["NIXLIB-GRAPH-ASSETS-029"];
    } ''
      collect() {
        BIN_NAME=viewer PKG_NAME=viewer ${tools.artifacts}/bin/bloomery-artifacts assets \
          '{"workspace":{},"local":[],"extra":[]}' "$@"
      }
      if collect ${left} ${other} 2>forward; then fail "accepted conflicting files"; fi
      if collect ${other} ${left} 2>reverse; then fail "accepted reversed conflict"; fi
      cmp forward reverse
      grep -F 'viewer: conflicting asset assets/nested/common.txt' forward
      grep -F '${left}/assets/nested/common.txt' forward
      grep -F '${other}/assets/nested/common.txt' forward
    '';
}
